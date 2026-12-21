//! Helpers shared by the integration tests: a recording RTI service, a killable TCP proxy, raw protocol
//! peers for both roles and certificate generation.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use bytes::Bytes;
use microrti_fedpro::frame::{Frame, Message, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION};
use microrti_fedpro::transport::{Listener, MessageStream};
use microrti_fedpro::{
    CallOutcome, CallbackSender, CallbackStream, ClientConfig, CloseReason, Endpoint, FedProError,
    ListenerConfig, PendingResponse, RtiService, SequenceNumber, Server, ServerConfig, ServerHandle,
    ServerTls, SessionId, TlsMode, TrustAnchors,
};
use microrti_proto::{
    CallRequest, CallResponse, CallbackRequest, CallbackResponse, ExceptionData, GetObjectClassHandleRequest,
    GetObjectClassHandleResponse, ObjectClassHandle, ObjectInstanceNameReservationSucceeded,
    ReserveObjectInstanceNameRequest, ReserveObjectInstanceNameResponse, call_request, call_response,
    callback_request, callback_response,
};
use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::{AbortHandle, JoinHandle};

/// Upper bound on the duration of one test.
pub const TEST_LIMIT: Duration = Duration::from_secs(40);

/// Runs a test body with an upper bound on its duration.
pub async fn bounded<F: Future>(body: F) -> F::Output {
    tokio::time::timeout(TEST_LIMIT, body).await.expect("the test exceeded its time limit")
}

/// Polls `condition` until it holds; panics after ten seconds.
pub async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// How late the runtime runs a task: a ticker sleeps a few milliseconds again and again and keeps the
/// longest interval between two of its wake-ups. A test whose subject is a time limit of the code, such
/// as heartbeats that must keep a session alive, tells with it a fault of the code from a stall of the
/// whole runtime on a loaded machine, during which no time limit can be held.
pub struct StallWatch {
    longest: Arc<Mutex<Duration>>,
    ticker: JoinHandle<()>,
}

impl StallWatch {
    pub fn start() -> StallWatch {
        let longest = Arc::new(Mutex::new(Duration::ZERO));
        let ticker = tokio::spawn({
            let longest = longest.clone();
            async move {
                let mut last = Instant::now();
                loop {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                    let now = Instant::now();
                    let mut longest = longest.lock().unwrap();
                    *longest = (*longest).max(now - last);
                    last = now;
                }
            }
        });
        StallWatch { longest, ticker }
    }

    /// The longest interval between two wake-ups of the ticker so far.
    pub fn longest(&self) -> Duration {
        *self.longest.lock().unwrap()
    }
}

impl Drop for StallWatch {
    fn drop(&mut self) {
        self.ticker.abort();
    }
}

/// A call the test service answers by echoing `name`.
pub fn echo_request(name: &str) -> CallRequest {
    let request = GetObjectClassHandleRequest { object_class_name: name.to_owned() };
    CallRequest { call_request: Some(call_request::CallRequest::GetObjectClassHandleRequest(request)) }
}

/// The response the test service gives to [`echo_request`].
pub fn echo_response(name: &str) -> CallResponse {
    let handle = ObjectClassHandle { data: Bytes::from(name.as_bytes().to_vec()) };
    let response = GetObjectClassHandleResponse { result: Some(handle) };
    CallResponse { call_response: Some(call_response::CallResponse::GetObjectClassHandleResponse(response)) }
}

/// The name echoed in a response of the test service.
pub fn echoed(response: &CallResponse) -> String {
    match &response.call_response {
        Some(call_response::CallResponse::GetObjectClassHandleResponse(response)) => {
            let handle = response.result.as_ref().expect("handle");
            String::from_utf8(handle.data.to_vec()).expect("utf-8")
        }
        other => panic!("not an echo response: {other:?}"),
    }
}

/// The exception carried by a response, if any.
pub fn exception_of(response: &CallResponse) -> Option<ExceptionData> {
    match &response.call_response {
        Some(call_response::CallResponse::ExceptionData(exception)) => Some(exception.clone()),
        _ => None,
    }
}

/// A call that makes the test service push one callback named `name` to the calling session.
pub fn reserve_request(name: &str) -> CallRequest {
    let request = ReserveObjectInstanceNameRequest { object_instance_name: name.to_owned() };
    CallRequest { call_request: Some(call_request::CallRequest::ReserveObjectInstanceNameRequest(request)) }
}

/// A callback request carrying `name`.
pub fn named_callback(name: &str) -> CallbackRequest {
    let callback = ObjectInstanceNameReservationSucceeded { object_instance_name: name.to_owned() };
    CallbackRequest {
        callback_request: Some(callback_request::CallbackRequest::ObjectInstanceNameReservationSucceeded(
            callback,
        )),
    }
}

/// The name carried by a callback request built with [`named_callback`].
pub fn callback_name(callback: &CallbackRequest) -> String {
    match &callback.callback_request {
        Some(callback_request::CallbackRequest::ObjectInstanceNameReservationSucceeded(callback)) => {
            callback.object_instance_name.clone()
        }
        other => panic!("not a named callback: {other:?}"),
    }
}

/// `true` when a callback response reports success.
pub fn callback_succeeded(response: &CallbackResponse) -> bool {
    matches!(response.callback_response, Some(callback_response::CallbackResponse::CallbackSucceeded(_)))
}

/// What the test service has seen.
#[derive(Default)]
pub struct Recorded {
    pub senders: BTreeMap<SessionId, CallbackSender>,
    pub opened: Vec<SessionId>,
    pub calls: Vec<(SessionId, String)>,
    pub callback_responses: Vec<(SessionId, CallbackResponse)>,
    /// The position each answered callback request had among those of its session, in arrival order.
    pub callback_positions: Vec<u64>,
    /// Calls (`call:NAME`) and callback responses (`answer:ok` or `answer:EXCEPTION`) in the order the
    /// service saw them.
    pub events: Vec<String>,
    pub closed: Vec<(SessionId, CloseReason)>,
    in_call: BTreeSet<SessionId>,
    /// Set when two calls of one session overlapped or a call ran outside opened..closed.
    pub violations: Vec<String>,
}

/// An RTI service that records everything and answers:
/// * [`echo_request`] with [`echo_response`]; the name `panic` makes the service panic, names starting
///   with `slow` take a few milliseconds, names starting with `gate` wait for
///   [`TestService::open_gate`] and `burst:N` pushes N callbacks named `burst-0`... first;
/// * [`reserve_request`] with a callback of the same name followed by the empty response.
///
/// A callback response that reports a failure with the exception name `panic` makes the service panic;
/// one with the exception name `callback:NAME` makes it push a callback named `NAME`.
///
/// A call whose name starts with `later:` is answered later ([`CallOutcome::Pending`]): once
/// [`TestService::release_pending`] is called, with the echo of its name; abandoned before, with the
/// exception `RTIinternalError` "abandoned". One whose name starts with `busy:` stands for a call whose
/// execution has begun: abandoned, it still answers with its echo once released.
#[derive(Default)]
pub struct TestService {
    recorded: Mutex<Recorded>,
    gate_open: Mutex<bool>,
    gate_changed: std::sync::Condvar,
    pending: Arc<PendingCalls>,
}

/// The calls answered later, as the service sees them.
#[derive(Default)]
pub struct PendingCalls {
    released: AtomicBool,
    release: tokio::sync::Notify,
    /// Pending calls that began.
    pub begun: AtomicUsize,
    /// Pending calls whose response future was polled.
    pub polled: AtomicUsize,
    /// Pending calls the session asked to abandon.
    pub abandoned: AtomicUsize,
    /// Pending calls whose future was dropped before it ended.
    pub dropped: AtomicUsize,
    /// Set by the last abandon request.
    abandon_requested: AtomicBool,
}

/// Counts a pending call as dropped unless it ended.
struct DropWitness(Arc<PendingCalls>, bool);

impl Drop for DropWitness {
    fn drop(&mut self) {
        if !self.1 {
            self.0.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl TestService {
    pub fn recorded(&self) -> MutexGuard<'_, Recorded> {
        self.recorded.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn calls(&self) -> Vec<String> {
        self.recorded().calls.iter().map(|(_, name)| name.clone()).collect()
    }

    pub fn closed(&self) -> Vec<(SessionId, CloseReason)> {
        self.recorded().closed.clone()
    }

    pub fn close_reasons(&self) -> Vec<CloseReason> {
        self.recorded().closed.iter().map(|(_, reason)| reason.clone()).collect()
    }

    pub fn callback_response_count(&self) -> usize {
        self.recorded().callback_responses.len()
    }

    /// The callback sender of the only session opened so far.
    pub fn only_sender(&self) -> CallbackSender {
        let recorded = self.recorded();
        assert_eq!(recorded.opened.len(), 1, "exactly one session expected");
        recorded.senders[&recorded.opened[0]].clone()
    }

    pub fn violations(&self) -> Vec<String> {
        self.recorded().violations.clone()
    }

    /// The calls and callback responses the service saw so far, see [`Recorded::events`].
    pub fn events(&self) -> Vec<String> {
        self.recorded().events.clone()
    }

    /// The calls answered later: how many began, how many were abandoned.
    pub fn pending(&self) -> &PendingCalls {
        &self.pending
    }

    /// Lets the pending calls end, the ones to come included.
    pub fn release_pending(&self) {
        self.pending.released.store(true, Ordering::SeqCst);
        self.pending.release.notify_waiters();
    }

    /// Lets the calls whose name starts with `gate` return, the ones to come included.
    pub fn open_gate(&self) {
        *self.gate_open.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.gate_changed.notify_all();
    }

    /// Blocks until [`TestService::open_gate`]; gives up after ten seconds so that a failing test ends.
    fn wait_for_gate(&self) {
        let open = self.gate_open.lock().unwrap_or_else(PoisonError::into_inner);
        let _open = self
            .gate_changed
            .wait_timeout_while(open, Duration::from_secs(10), |open| !*open)
            .unwrap_or_else(PoisonError::into_inner);
    }
}

impl RtiService for TestService {
    fn begin_call(&self, session: SessionId, request: CallRequest) -> CallOutcome {
        let name = match &request.call_request {
            Some(call_request::CallRequest::GetObjectClassHandleRequest(request))
                if request.object_class_name.starts_with("later:")
                    || request.object_class_name.starts_with("busy:") =>
            {
                request.object_class_name.clone()
            }
            _ => return CallOutcome::Ready(self.call(session, request)),
        };
        {
            let mut recorded = self.recorded();
            recorded.calls.push((session, name.clone()));
            recorded.events.push(format!("call:{name}"));
        }
        let pending = Arc::clone(&self.pending);
        pending.begun.fetch_add(1, Ordering::SeqCst);
        let abandoning = Arc::clone(&pending);
        let abandon = move || {
            abandoning.abandoned.fetch_add(1, Ordering::SeqCst);
            abandoning.abandon_requested.store(true, Ordering::SeqCst);
            abandoning.release.notify_waiters();
        };
        let busy = name.starts_with("busy:");
        CallOutcome::Pending(PendingResponse::new(
            async move {
                let mut witness = DropWitness(Arc::clone(&pending), false);
                pending.polled.fetch_add(1, Ordering::SeqCst);
                let response = loop {
                    let woken = pending.release.notified();
                    if pending.released.load(Ordering::SeqCst) {
                        break echo_response(&name);
                    }
                    if !busy && pending.abandon_requested.load(Ordering::SeqCst) {
                        let exception = ExceptionData {
                            exception_name: "RTIinternalError".to_owned(),
                            details: format!("abandoned: {name}"),
                        };
                        break CallResponse {
                            call_response: Some(call_response::CallResponse::ExceptionData(exception)),
                        };
                    }
                    woken.await;
                };
                witness.1 = true;
                response
            },
            abandon,
        ))
    }

    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        let mut recorded = self.recorded();
        assert_eq!(callbacks.session(), session);
        recorded.opened.push(session);
        recorded.senders.insert(session, callbacks);
    }

    fn call(&self, session: SessionId, request: CallRequest) -> CallResponse {
        let name = match request.call_request {
            Some(call_request::CallRequest::GetObjectClassHandleRequest(request)) => {
                request.object_class_name
            }
            Some(call_request::CallRequest::ReserveObjectInstanceNameRequest(request)) => {
                let mut recorded = self.recorded();
                let name = request.object_instance_name;
                recorded.calls.push((session, format!("reserve:{name}")));
                recorded.senders[&session].send(named_callback(&name)).expect("session open");
                let response = ReserveObjectInstanceNameResponse {};
                return CallResponse {
                    call_response: Some(call_response::CallResponse::ReserveObjectInstanceNameResponse(
                        response,
                    )),
                };
            }
            other => {
                let exception = ExceptionData {
                    exception_name: "RTIinternalError".to_owned(),
                    details: format!("the test service does not implement {other:?}"),
                };
                return CallResponse {
                    call_response: Some(call_response::CallResponse::ExceptionData(exception)),
                };
            }
        };
        {
            let mut recorded = self.recorded();
            if !recorded.in_call.insert(session) {
                recorded.violations.push(format!("overlapping calls in session {session}"));
            }
            if !recorded.opened.contains(&session)
                || recorded.closed.iter().any(|(closed, _)| *closed == session)
            {
                recorded.violations.push(format!("call outside the life of session {session}"));
            }
            recorded.calls.push((session, name.clone()));
            recorded.events.push(format!("call:{name}"));
        }
        if name.starts_with("slow") {
            std::thread::sleep(Duration::from_millis(3));
        }
        if name.starts_with("gate") {
            self.wait_for_gate();
        }
        if let Some(count) = name.strip_prefix("burst:") {
            let sender = self.recorded().senders[&session].clone();
            for index in 0..count.parse::<usize>().expect("burst size") {
                sender.send(named_callback(&format!("burst-{index}"))).expect("session open");
            }
        }
        self.recorded().in_call.remove(&session);
        if name == "panic" {
            panic!("panic requested by the test");
        }
        echo_response(&name)
    }

    fn callback_response(&self, session: SessionId, callback: u64, response: CallbackResponse) {
        let failure = match &response.callback_response {
            Some(callback_response::CallbackResponse::CallbackFailed(failure)) => {
                Some(failure.exception_name.clone())
            }
            _ => None,
        };
        {
            let mut recorded = self.recorded();
            recorded.events.push(format!("answer:{}", failure.as_deref().unwrap_or("ok")));
            recorded.callback_positions.push(callback);
            recorded.callback_responses.push((session, response));
        }
        if failure.as_deref() == Some("panic") {
            panic!("panic requested by the test");
        }
        if let Some(name) = failure.as_deref().and_then(|failure| failure.strip_prefix("callback:")) {
            let sender = self.recorded().senders[&session].clone();
            sender.send(named_callback(name)).expect("session open");
        }
    }

    fn session_closed(&self, session: SessionId, reason: CloseReason) {
        let mut recorded = self.recorded();
        if recorded.in_call.contains(&session) {
            recorded.violations.push(format!("session {session} closed during a call"));
        }
        recorded.closed.push((session, reason));
    }
}

/// The *ring* provider of rustls, whose constructor rustls 0.23.48 deprecates (no post-quantum key
/// exchange), with the key exchange groups of the crates: X25519, P-256, P-384, in that order.
#[allow(deprecated)]
pub fn ring_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::CryptoProvider {
        kx_groups: OUR_GROUPS.to_vec(),
        ..rustls::crypto::ring::default_provider()
    }
}

/// The key exchange groups of the crates, in their order.
pub const OUR_GROUPS: [&dyn rustls::crypto::SupportedKxGroup; 3] = [X25519, SECP256R1, SECP384R1];

/// What a TLS client offers for the key exchange, as a server that has the X25519 group only sees it: the
/// groups the client lists, in its order, and the kind of handshake, `Full` when its first ClientHello
/// carried an X25519 key share, `FullWithHelloRetryRequest` when the server had to ask for one.
#[derive(Debug, PartialEq)]
pub struct KeyExchangeOffer {
    pub groups: Vec<rustls::NamedGroup>,
    pub handshake: Option<rustls::HandshakeKind>,
}

impl KeyExchangeOffer {
    /// The offer of the crates: their groups, and an X25519 key share.
    pub fn ours() -> KeyExchangeOffer {
        KeyExchangeOffer {
            groups: OUR_GROUPS.iter().map(|group| group.name()).collect(),
            handshake: Some(rustls::HandshakeKind::Full),
        }
    }
}

/// A TLS server on the loopback interface with `certificate` and the X25519 group only, for the
/// [`KeyExchangeOffer`] of the first client that completes a handshake with it.
pub struct X25519OnlyServer {
    pub addr: SocketAddr,
    offer: std::thread::JoinHandle<KeyExchangeOffer>,
}

impl X25519OnlyServer {
    pub fn start(certificate: &TestCertificate) -> X25519OnlyServer {
        let chain = rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes())
            .collect::<Result<Vec<_>, _>>()
            .expect("certificate");
        let key =
            rustls_pemfile::private_key(&mut certificate.key_pem.as_bytes()).expect("key").expect("a key");
        let provider = rustls::crypto::CryptoProvider { kx_groups: vec![X25519], ..ring_provider() };
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .expect("certificate and key");
        let listener = std::net::TcpListener::bind(loopback()).expect("bind");
        let addr = listener.local_addr().expect("address");
        let offer = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("a client");
            tcp.set_read_timeout(Some(Duration::from_secs(20))).expect("timeout");
            let mut acceptor = rustls::server::Acceptor::default();
            let accepted = loop {
                assert_ne!(acceptor.read_tls(&mut tcp).expect("ClientHello"), 0, "the client left");
                if let Some(accepted) = acceptor.accept().map_err(|(error, _)| error).expect("ClientHello") {
                    break accepted;
                }
            };
            let groups = accepted.client_hello().named_groups().unwrap_or_default().to_vec();
            let mut connection =
                accepted.into_connection(Arc::new(config)).map_err(|(error, _)| error).unwrap();
            while connection.is_handshaking() {
                connection.complete_io(&mut tcp).expect("the TLS handshake");
            }
            KeyExchangeOffer { groups, handshake: connection.handshake_kind() }
        });
        X25519OnlyServer { addr, offer }
    }

    /// The offer of the client, once its handshake is over.
    pub fn offer(self) -> KeyExchangeOffer {
        self.offer.join().expect("the handshake of the client")
    }
}

/// The loopback address with a port chosen by the system.
pub fn loopback() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 0))
}

/// A server configuration with one TCP listener on the loopback interface.
pub fn tcp_server_config() -> ServerConfig {
    let mut config = ServerConfig::new(vec![ListenerConfig::tcp(loopback())]);
    config.handshake_timeout = Duration::from_secs(3);
    config
}

/// A running server with its recording service.
pub struct TestServer {
    pub handle: ServerHandle,
    pub addrs: Vec<SocketAddr>,
    pub service: Arc<TestService>,
    pub task: JoinHandle<Result<(), FedProError>>,
}

impl TestServer {
    pub async fn start(config: ServerConfig) -> TestServer {
        let server = Server::bind(config).await.expect("bind");
        let handle = server.handle();
        let addrs = server.local_addrs();
        let service = Arc::new(TestService::default());
        let task = tokio::spawn(server.serve(service.clone()));
        TestServer { handle, addrs, service, task }
    }

    /// Address of the first listener.
    pub fn addr(&self) -> SocketAddr {
        self.addrs[0]
    }

    /// TCP endpoint of the first listener.
    pub fn endpoint(&self) -> Endpoint {
        Endpoint::tcp("127.0.0.1", self.addr().port())
    }

    /// Shuts the server down and waits for `serve` to return.
    pub async fn stop(self) -> Arc<TestService> {
        self.handle.shutdown();
        tokio::time::timeout(Duration::from_secs(10), self.task)
            .await
            .expect("serve returns after shutdown")
            .expect("serve task")
            .expect("serve result");
        self.service
    }
}

/// Client settings with short auxiliary time limits; the standard timeouts keep their defaults.
pub fn client_config(endpoint: Endpoint) -> ClientConfig {
    let mut config = ClientConfig::new(endpoint);
    config.connect_timeout = Duration::from_secs(3);
    config.new_session_timeout = Duration::from_secs(3);
    config.terminate_timeout = Duration::from_secs(3);
    config.reconnect_interval = Duration::from_millis(20);
    config
}

/// Answers every callback with success and records the names in order.
pub fn answer_callbacks(mut callbacks: CallbackStream) -> (Arc<Mutex<Vec<String>>>, JoinHandle<()>) {
    let names = Arc::new(Mutex::new(Vec::new()));
    let recorded = names.clone();
    let task = tokio::spawn(async move {
        while let Some(callback) = callbacks.next().await {
            recorded.lock().unwrap().push(callback_name(&callback.request));
            callback.succeed();
        }
    });
    (names, task)
}

/// A self-signed certificate for `localhost` and `127.0.0.1` with its private key.
pub struct TestCertificate {
    pub certificate_pem: String,
    pub key_pem: String,
}

impl TestCertificate {
    pub fn generate() -> TestCertificate {
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let generated = rcgen::generate_simple_self_signed(names).expect("certificate");
        TestCertificate {
            certificate_pem: generated.cert.pem(),
            key_pem: generated.signing_key.serialize_pem(),
        }
    }

    pub fn server_tls(&self) -> ServerTls {
        ServerTls::from_pem(self.certificate_pem.clone(), self.key_pem.clone())
    }

    /// Validation mode trusting exactly this certificate.
    pub fn trusted(&self) -> TlsMode {
        TlsMode::ServerAuth(TrustAnchors::Pem(self.certificate_pem.clone().into_bytes()))
    }
}

struct ProxyState {
    target: SocketAddr,
    blocked: AtomicBool,
    accepted: AtomicUsize,
    /// Bumped by [`Proxy::cut_federate_side`]; the relays that existed then stop relaying.
    cut: watch::Sender<u64>,
    /// Bytes the RTI sent on connections whose federate side was cut.
    discarded: AtomicUsize,
    relays: Mutex<Vec<AbortHandle>>,
}

/// A TCP relay in front of a server whose connections can be killed at any time.
pub struct Proxy {
    pub addr: SocketAddr,
    state: Arc<ProxyState>,
    accepting: JoinHandle<()>,
}

impl Proxy {
    pub async fn start(target: SocketAddr) -> Proxy {
        let listener = TcpListener::bind(loopback()).await.expect("proxy bind");
        let addr = listener.local_addr().expect("proxy address");
        let state = Arc::new(ProxyState {
            target,
            blocked: AtomicBool::new(false),
            accepted: AtomicUsize::new(0),
            cut: watch::Sender::new(0),
            discarded: AtomicUsize::new(0),
            relays: Mutex::new(Vec::new()),
        });
        let shared = state.clone();
        let accepting = tokio::spawn(async move {
            while let Ok((mut downstream, _)) = listener.accept().await {
                shared.accepted.fetch_add(1, Ordering::SeqCst);
                if shared.blocked.load(Ordering::SeqCst) {
                    continue;
                }
                let target = shared.target;
                // Subscribed here, in the accepting task: a cut requested later reaches this relay
                // whenever it gets to run, and one requested earlier does not.
                let mut cut = shared.cut.subscribe();
                let state = shared.clone();
                let relay = tokio::spawn(async move {
                    let Ok(mut upstream) = TcpStream::connect(target).await else { return };
                    tokio::select! {
                        _ = tokio::io::copy_bidirectional(&mut downstream, &mut upstream) => return,
                        _ = cut.changed() => {}
                    }
                    drop(downstream);
                    let mut buffer = [0u8; 4096];
                    while let Ok(read) = upstream.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        state.discarded.fetch_add(read, Ordering::SeqCst);
                    }
                });
                shared.relays.lock().unwrap().push(relay.abort_handle());
            }
        });
        Proxy { addr, state, accepting }
    }

    pub fn endpoint(&self) -> Endpoint {
        Endpoint::tcp("127.0.0.1", self.addr.port())
    }

    /// Drops every relayed connection, with whatever data was in flight.
    pub fn kill_connections(&self) {
        for relay in self.state.relays.lock().unwrap().drain(..) {
            relay.abort();
        }
    }

    /// Closes the federate side of every relayed connection and keeps the RTI side open: the RTI still
    /// sees a connected federate, and what it sends from now on is counted and discarded. Connections
    /// accepted later are relayed normally.
    pub fn cut_federate_side(&self) {
        self.state.cut.send_modify(|generation| *generation += 1);
    }

    /// Number of bytes the RTI sent into connections cut by [`Proxy::cut_federate_side`].
    pub fn discarded(&self) -> usize {
        self.state.discarded.load(Ordering::SeqCst)
    }

    /// While blocked, new connections are accepted and dropped at once.
    pub fn block(&self, blocked: bool) {
        self.state.blocked.store(blocked, Ordering::SeqCst);
    }

    /// Number of connections accepted so far, relayed or not.
    pub fn accepted(&self) -> usize {
        self.state.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.accepting.abort();
        self.kill_connections();
    }
}

fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

/// Encodes a message with the given header fields.
pub fn encode(sequence_number: u32, session_id: u64, last_received: Option<u32>, message: Message) -> Bytes {
    Frame::new(seq(sequence_number), session_id, last_received.map(seq), message).encode().expect("encodable")
}

/// A raw protocol connection to `addr` over TCP.
pub async fn raw_connect(addr: SocketAddr) -> MessageStream {
    MessageStream::connect(&Endpoint::tcp("127.0.0.1", addr.port()), 1 << 22).await.expect("raw connection")
}

/// Receives the next message of a raw connection; panics when none arrives within five seconds.
pub async fn recv_frame(stream: &mut MessageStream) -> Frame {
    match tokio::time::timeout(Duration::from_secs(5), stream.recv()).await {
        Ok(Ok(Some(frame))) => frame,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// Expects the peer to close the connection (end of stream or reset) within five seconds.
pub async fn expect_closed(stream: &mut MessageStream) {
    match tokio::time::timeout(Duration::from_secs(5), stream.recv()).await {
        Ok(Ok(None)) | Ok(Err(FedProError::Transport(_))) => {}
        other => panic!("expected the connection to be closed, got {other:?}"),
    }
}

/// Opens a raw connection and creates a session on it; returns the connection and the session id.
pub async fn raw_session(addr: SocketAddr) -> (MessageStream, u64) {
    let mut stream = raw_connect(addr).await;
    let request = encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: PROTOCOL_VERSION });
    stream.send(request).await.expect("send");
    let status = recv_frame(&mut stream).await;
    assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
    assert_ne!(status.session_id, NO_SESSION_ID);
    (stream, status.session_id)
}

/// A scripted RTI: a listener whose connections the test drives message by message.
pub struct FakeRti {
    listener: Listener,
}

impl FakeRti {
    pub async fn bind() -> FakeRti {
        FakeRti { listener: Listener::bind(&ListenerConfig::tcp(loopback())).await.expect("bind") }
    }

    pub fn endpoint(&self) -> Endpoint {
        Endpoint::tcp("127.0.0.1", self.listener.local_addr().port())
    }

    /// Accepts the next connection; panics when none arrives within five seconds.
    pub async fn accept(&self) -> MessageStream {
        let incoming = tokio::time::timeout(Duration::from_secs(5), self.listener.accept())
            .await
            .expect("a connection within five seconds")
            .expect("accept");
        incoming.handshake(1 << 22).await.expect("handshake")
    }

    /// Accepts a connection, expects `CTRL_NEW_SESSION` and grants the session `session_id`.
    pub async fn accept_session(&self, session_id: u64) -> MessageStream {
        let mut stream = self.accept().await;
        let request = recv_frame(&mut stream).await;
        assert_eq!(request.message, Message::NewSession { protocol_version: PROTOCOL_VERSION });
        let status = Message::NewSessionStatus { status: NewSessionStatus::Success };
        stream.send(encode(0, session_id, None, status)).await.expect("send");
        stream
    }

    /// `true` when no connection arrives within `quiet`.
    pub async fn stays_quiet(&self, quiet: Duration) -> bool {
        tokio::time::timeout(quiet, self.listener.accept()).await.is_err()
    }
}
