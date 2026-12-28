//! Helpers shared by the end-to-end suites: a real RTI server on ports chosen by the system, federates
//! built on `RtiAmbassador`, certificates, a TCP proxy to break connections, bounded waits.
//!
//! A scenario is a few lines:
//!
//! ```ignore
//! let rti = TestRti::start();
//! let chef = Federate::connect(&rti.address(TransportKind::Tcp));
//! let guest = Federate::connect(&rti.address(TransportKind::WebSocket));
//! chef.rti.create_federation_execution("Lunch", &fom)?;
//! guest.rti.join_federation_execution("Guest", "Lunch")?;
//! let discovered = guest.wait_for("the soup", |c| matches!(c, Callback::DiscoverObjectInstance { .. }));
//! rti.wait_until("both joined", |status| status.federates == 2);
//! ```
#![allow(dead_code)]

pub mod admin;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use microrti::{
    RtiServer, RunningServer, ServerSettings, ServerStatus, ServerTls, StatusSnapshot, TlsSettings,
    TransportKind,
};
use microrti_client::{
    Callback, CallbackFn, CallbackModel, Credentials, ExceptionKind, NullFederateAmbassador, ResignAction,
    RtiAmbassador, RtiConfiguration, RtiResult, ServiceGroup,
};
use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};

/// The checksum that ends a federation save (snapshot format 8 of the engine: the CRC-32 of every byte
/// before it, little-endian) computed again over `body`, a save without its last four bytes, as a
/// deliberate edit of a save file would do.
pub fn resealed_save(body: &[u8]) -> Vec<u8> {
    let mut bytes = body.to_vec();
    bytes.extend_from_slice(&crc32fast::hash(body).to_le_bytes());
    bytes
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
    pub address: SocketAddr,
    offer: JoinHandle<KeyExchangeOffer>,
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
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        let offer = std::thread::spawn(move || {
            let (mut tcp, _) = listener.accept().expect("a client");
            tcp.set_read_timeout(Some(WAIT)).expect("timeout");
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
        X25519OnlyServer { address, offer }
    }

    /// The offer of the client, once its handshake is over.
    pub fn offer(self) -> KeyExchangeOffer {
        self.offer.join().expect("the handshake of the client")
    }
}

/// Upper bound of every wait in the suites. Generous: it only matters when something is broken.
pub const WAIT: Duration = Duration::from_secs(20);

/// The four transports of 12.13.5.
pub const ALL_TRANSPORTS: [TransportKind; 4] =
    [TransportKind::Tcp, TransportKind::Tls, TransportKind::WebSocket, TransportKind::WebSocketSecure];

/// Polls `condition` until it holds; panics after [`WAIT`].
pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A file in the system's temporary directory, removed on drop.
pub struct TempFile {
    pub path: PathBuf,
}

impl TempFile {
    pub fn new(name: &str, content: &str) -> TempFile {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("microrti-e2e-{}-{unique}-{name}", std::process::id()));
        std::fs::write(&path, content).expect("write a temporary file");
        TempFile { path }
    }

    pub fn path_text(&self) -> String {
        self.path.display().to_string()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The path of a temporary directory that does not exist yet, removed on drop.
pub struct TempDirectory(pub PathBuf);

impl TempDirectory {
    pub fn new(name: &str) -> TempDirectory {
        let base = TempFile::new(name, "");
        std::fs::remove_file(&base.path).unwrap();
        TempDirectory(base.path.clone())
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A self-signed certificate for `localhost` and `127.0.0.1`, with its private key.
pub struct TestCertificate {
    pub certificate_pem: String,
    pub key_pem: String,
}

impl TestCertificate {
    pub fn generate() -> TestCertificate {
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let generated = rcgen::generate_simple_self_signed(names).expect("generate a certificate");
        TestCertificate {
            certificate_pem: generated.cert.pem(),
            key_pem: generated.signing_key.serialize_pem(),
        }
    }

    /// The server side: the certificate and its key.
    pub fn tls_settings(&self) -> TlsSettings {
        TlsSettings::Pem(ServerTls::from_pem(self.certificate_pem.clone(), self.key_pem.clone()))
    }

    /// The federate side: a PEM file holding the certificate as trust anchor.
    pub fn trust_anchor_file(&self) -> TempFile {
        TempFile::new("anchor.pem", &self.certificate_pem)
    }
}

/// A real RTI server for one test, listening on the loopback interface.
pub struct TestRti {
    server: RunningServer,
    /// The certificate of the `tls` and `wss` listeners.
    pub certificate: TestCertificate,
}

impl TestRti {
    /// An RTI with default settings and one listener per transport.
    pub fn start() -> TestRti {
        TestRti::with(|_| {})
    }

    /// An RTI whose settings `customize` may change before the start (timeouts, authorization,
    /// listeners).
    pub fn with(customize: impl FnOnce(&mut ServerSettings)) -> TestRti {
        let certificate = TestCertificate::generate();
        let mut settings = ServerSettings::loopback(&ALL_TRANSPORTS);
        settings.tls = certificate.tls_settings();
        customize(&mut settings);
        let server = RtiServer::start(settings).expect("start the RTI server");
        TestRti { server, certificate }
    }

    /// The RTI address of the listener of a transport, as a federate writes it.
    pub fn address(&self, transport: TransportKind) -> String {
        self.server.local_endpoint(transport).expect("a listener of that transport")
    }

    /// The socket address of the listener of a transport.
    pub fn socket_addr(&self, transport: TransportKind) -> SocketAddr {
        let listener = self.server.listeners().iter().find(|listener| listener.transport == transport);
        listener.expect("a listener of that transport").address
    }

    pub fn server(&self) -> &RunningServer {
        &self.server
    }

    pub fn status(&self) -> ServerStatus {
        self.server.status()
    }

    pub fn snapshot(&self) -> StatusSnapshot {
        self.server.status().snapshot()
    }

    /// Waits until the numbers of the server satisfy `condition`; panics after [`WAIT`].
    pub fn wait_until(&self, what: &str, condition: impl Fn(&StatusSnapshot) -> bool) -> StatusSnapshot {
        let status = self.status();
        wait_until(what, || condition(&status.snapshot()));
        status.snapshot()
    }

    /// Stops the server and checks that nothing is left behind.
    pub fn shutdown(self) {
        let status = self.server.status();
        self.server.shutdown();
        let left = status.snapshot();
        assert_eq!((left.sessions, left.connected, left.federates), (0, 0, 0), "after shutdown: {left:?}");
    }
}

/// How a test federate connects.
#[derive(Clone, Debug)]
pub struct Connect {
    pub address: String,
    pub additional_settings: String,
    pub credentials: Option<Credentials>,
    pub model: CallbackModel,
}

impl Connect {
    /// IMMEDIATE callback model, no credentials, no additional settings.
    pub fn to(address: &str) -> Connect {
        Connect {
            address: address.to_owned(),
            additional_settings: String::new(),
            credentials: None,
            model: CallbackModel::Immediate,
        }
    }

    /// Adds one `KEY=VALUE` line to the additional settings.
    pub fn setting(mut self, key: &str, value: impl std::fmt::Display) -> Connect {
        self.additional_settings.push_str(&format!("{key}={value}\n"));
        self
    }

    pub fn credentials(mut self, credentials: Credentials) -> Connect {
        self.credentials = Some(credentials);
        self
    }

    pub fn password(self, password: &str) -> Connect {
        self.credentials(Credentials::plain_text_password(password))
    }

    pub fn model(mut self, model: CallbackModel) -> Connect {
        self.model = model;
        self
    }

    /// Connects through the process-wide connectors, as an application does.
    pub fn connect(&self) -> RtiResult<Federate> {
        self.connect_with(RtiAmbassador::new())
    }

    /// Connects the given ambassador (one with its own connector, or an embedded one).
    pub fn connect_with(&self, rti: RtiAmbassador) -> RtiResult<Federate> {
        self.connect_failing(rti, |_| None)
    }

    /// [`Connect::connect_with`] for a federate whose federate ambassador fails some callbacks:
    /// `failure` gives the message of the `FederateInternalError` it answers with. The callback is
    /// recorded all the same.
    pub fn connect_failing(
        &self,
        rti: RtiAmbassador,
        failure: impl Fn(&Callback) -> Option<String> + Send + Sync + 'static,
    ) -> RtiResult<Federate> {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let ambassador = CallbackFn::new(move |callback: Callback| {
            let outcome = failure(&callback);
            sink.lock().unwrap().push(callback);
            outcome.map_or(Ok(()), |message| Err(message.into()))
        });
        let configuration = RtiConfiguration::new()
            .with_rti_address(self.address.clone())
            .with_additional_settings(self.additional_settings.clone());
        match &self.credentials {
            Some(credentials) => rti.connect_with_configuration_and_credentials(
                ambassador,
                self.model,
                &configuration,
                credentials,
            )?,
            None => rti.connect_with_configuration(ambassador, self.model, &configuration)?,
        };
        Ok(Federate { rti, received, model: self.model })
    }
}

/// A federate: an RTI ambassador plus a federate ambassador that records every callback.
pub struct Federate {
    pub rti: RtiAmbassador,
    received: Arc<Mutex<Vec<Callback>>>,
    /// Kept here: the ambassador has none any more once it knows the connection is lost, while Connection
    /// Lost is still to be evoked.
    model: CallbackModel,
}

impl Federate {
    /// Connects to `address` with the defaults of [`Connect::to`]; panics when that fails.
    pub fn connect(address: &str) -> Federate {
        Connect::to(address).connect().unwrap_or_else(|error| panic!("connect to {address}: {error}"))
    }

    /// Every callback received so far, oldest first.
    pub fn callbacks(&self) -> Vec<Callback> {
        self.received.lock().unwrap().clone()
    }

    pub fn saw(&self, predicate: impl Fn(&Callback) -> bool) -> bool {
        self.received.lock().unwrap().iter().any(predicate)
    }

    /// Waits for a callback that satisfies `predicate` and returns it; panics after [`WAIT`]. With the
    /// EVOKED model the callbacks are evoked here.
    pub fn wait_for(&self, what: &str, predicate: impl Fn(&Callback) -> bool) -> Callback {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(found) = self.received.lock().unwrap().iter().find(|callback| predicate(callback)) {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; got {:?}", self.callbacks());
            if self.model == CallbackModel::Evoked {
                let _ =
                    self.rti.evoke_multiple_callbacks(Duration::from_millis(5), Duration::from_millis(50));
            } else {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }

    /// Disconnect service; panics when it fails.
    pub fn disconnect(self) {
        self.rti.disconnect().expect("disconnect");
        assert!(!self.rti.is_connected());
    }
}

/// Number of service calls [`basic_scenario`] sends to the RTI: Normalize Service Group once per group
/// and one Resign Federation Execution (the second Connect is refused by the ambassador itself).
pub const SCENARIO_CALLS: u64 = ServiceGroup::ALL.len() as u64 + 1;

/// One service invocation that the engine answers itself in every stage of its development: a federate
/// that is connected but not joined gets `FederateNotExecutionMember` from Normalize Service Group
/// (10.29), with the engine's explanation.
pub fn round_trip(rti: &RtiAmbassador, group: ServiceGroup) {
    let error = rti.normalize_service_group(group).expect_err("a federate that is not joined");
    assert_eq!(error.kind, ExceptionKind::FederateNotExecutionMember, "{error}");
    assert!(!error.message.is_empty());
}

/// What every link has to get right, using only what the engine offers in every stage of its
/// development: Connect has succeeded, services reach the engine, the exceptions the engine raises arrive
/// as those exceptions, the Connected state is kept by the ambassador.
pub fn basic_scenario(federate: &Federate) {
    let rti = &federate.rti;
    assert!(rti.is_connected());
    for group in ServiceGroup::ALL {
        round_trip(rti, *group);
    }
    let not_joined = rti.resign_federation_execution(ResignAction::NoAction).unwrap_err();
    assert_eq!(not_joined.kind, ExceptionKind::FederateNotExecutionMember, "{not_joined}");
    assert_eq!(rti.time_kind().unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);

    let twice = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
    assert_eq!(twice.kind, ExceptionKind::AlreadyConnected);
    assert!(!federate.saw(|callback| matches!(callback, Callback::ConnectionLost { .. })));
}

struct ProxyState {
    target: SocketAddr,
    blocked: AtomicBool,
    stalled: AtomicBool,
    stopped: AtomicBool,
    accepted: AtomicUsize,
    /// Both sockets of every connection that is being relayed, by relay number.
    sockets: Mutex<BTreeMap<usize, [TcpStream; 2]>>,
}

impl ProxyState {
    fn kill(&self) {
        let relayed = std::mem::take(&mut *self.sockets.lock().unwrap());
        for socket in relayed.into_values().flatten() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// A TCP relay in front of a listener of the RTI, to break connections under a live session.
pub struct TcpProxy {
    address: SocketAddr,
    state: Arc<ProxyState>,
    acceptor: Option<JoinHandle<()>>,
}

impl TcpProxy {
    /// Relays connections to `target`.
    pub fn start(target: SocketAddr) -> TcpProxy {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the proxy");
        let address = listener.local_addr().expect("proxy address");
        let state = Arc::new(ProxyState {
            target,
            blocked: AtomicBool::new(false),
            stalled: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            accepted: AtomicUsize::new(0),
            sockets: Mutex::new(BTreeMap::new()),
        });
        let acceptor = {
            let state = Arc::clone(&state);
            std::thread::spawn(move || {
                for incoming in listener.incoming() {
                    if state.stopped.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(client) = incoming else { continue };
                    if state.blocked.load(Ordering::SeqCst) {
                        continue;
                    }
                    let Ok(server) = TcpStream::connect(state.target) else { continue };
                    state.accepted.fetch_add(1, Ordering::SeqCst);
                    TcpProxy::relay(&state, client, server);
                }
            })
        };
        TcpProxy { address, state, acceptor: Some(acceptor) }
    }

    fn relay(state: &Arc<ProxyState>, client: TcpStream, server: TcpStream) {
        let (Ok(client_reader), Ok(server_reader)) = (client.try_clone(), server.try_clone()) else { return };
        let relay = state.accepted.load(Ordering::SeqCst);
        if let (Ok(first), Ok(second)) = (client.try_clone(), server.try_clone()) {
            state.sockets.lock().unwrap().insert(relay, [first, second]);
        }
        let pump = |mut from: TcpStream, mut to: TcpStream| {
            let state = Arc::clone(state);
            std::thread::spawn(move || {
                let mut buffer = [0u8; 16 * 1024];
                loop {
                    match from.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(count) => {
                            while state.stalled.load(Ordering::SeqCst)
                                && !state.stopped.load(Ordering::SeqCst)
                            {
                                std::thread::sleep(Duration::from_millis(5));
                            }
                            if to.write_all(&buffer[..count]).is_err() {
                                break;
                            }
                        }
                    }
                }
                // One direction ended: end the other one too and let go of every handle, so that both
                // sockets really close. A shutdown alone is not enough: it fails on a socket whose peer
                // has already closed its side, and the peer then never sees the end of the stream.
                state.sockets.lock().unwrap().remove(&relay);
                let _ = from.shutdown(Shutdown::Both);
                let _ = to.shutdown(Shutdown::Both);
            });
        };
        pump(client_reader, server);
        pump(server_reader, client);
    }

    /// The RTI address of the proxy.
    pub fn address(&self) -> String {
        format!("tcp://{}", self.address)
    }

    /// Breaks every relayed connection; new connections are still relayed.
    pub fn kill_connections(&self) {
        self.state.kill();
    }

    /// Breaks every relayed connection and refuses new ones: the RTI is unreachable.
    pub fn block(&self) {
        self.state.blocked.store(true, Ordering::SeqCst);
        self.state.kill();
    }

    /// Keeps the connections open and relays nothing more: the RTI looks frozen.
    pub fn stall(&self) {
        self.state.stalled.store(true, Ordering::SeqCst);
    }

    /// Relays new connections again.
    pub fn unblock(&self) {
        self.state.blocked.store(false, Ordering::SeqCst);
    }

    /// Number of connections relayed so far.
    pub fn accepted(&self) -> usize {
        self.state.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for TcpProxy {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::SeqCst);
        self.state.kill();
        // Wake the acceptor so that it sees the stop flag.
        let _ = TcpStream::connect(self.address);
        if let Some(acceptor) = self.acceptor.take() {
            let _ = acceptor.join();
        }
    }
}
