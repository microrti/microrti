//! Helpers of the tests: a small HTTP server that answers like the administration API of the contract and
//! records every request, over HTTP or HTTPS, and the binary run with bounded waits.
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
use serde_json::Value;

/// The binary under test.
pub const CLI: &str = env!("CARGO_BIN_EXE_microrti-cli");

/// Upper bound of every wait. Generous: it only matters when something is broken.
pub const WAIT: Duration = Duration::from_secs(30);

/// The token the tests give the tool.
pub const TOKEN: &str = "s3cr3t-admin-token";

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
    offer: std::thread::JoinHandle<KeyExchangeOffer>,
}

impl X25519OnlyServer {
    pub fn start(certificate: &TestCertificate) -> X25519OnlyServer {
        let provider = rustls::crypto::CryptoProvider { kx_groups: vec![X25519], ..ring_provider() };
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certificate.key_der.clone().into());
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .expect("protocol versions")
            .with_no_client_auth()
            .with_single_cert(vec![certificate.certificate_der.clone().into()], key)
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

/// The data of an answer of the API in its envelope.
pub fn envelope(data: &str) -> String {
    format!(r#"{{"as_of":"2026-12-08T10:00:00Z","revision":42,"data":{data}}}"#)
}

/// A list in its envelope.
pub fn list(items: &str) -> String {
    let count = serde_json::from_str::<Value>(items).ok().and_then(|items| items.as_array().map(Vec::len));
    envelope(&format!(r#"{{"items":{items},"total":{}}}"#, count.unwrap_or(0)))
}

/// What the test server answers to a route.
#[derive(Clone, Debug)]
pub enum Reply {
    /// A complete answer.
    Full { status: u16, content_type: String, body: String },
    /// A stream: the chunks, each sent after `pause`, then the end or a wait of `hold` with the
    /// connection open.
    Stream { content_type: String, chunks: Vec<String>, pause: Duration, hold: Option<Duration> },
    /// Nothing at all, for `hold`: the connection stays open without an answer.
    Silence { hold: Duration },
}

/// 200 with `data` in the envelope.
pub fn ok(data: &str) -> Reply {
    Reply::Full { status: 200, content_type: "application/json".into(), body: envelope(data) }
}

/// 200 with a list of `items` in the envelope.
pub fn ok_list(items: &str) -> Reply {
    Reply::Full { status: 200, content_type: "application/json".into(), body: list(items) }
}

/// A JSON answer with any status and body.
pub fn json(status: u16, body: &str) -> Reply {
    Reply::Full { status, content_type: "application/json".into(), body: body.into() }
}

/// An error of the API.
pub fn error(status: u16, code: &str, message: &str, hint: Option<&str>) -> Reply {
    let hint = hint.map_or("null".to_owned(), |hint| format!("{hint:?}"));
    json(status, &format!(r#"{{"error":{{"code":"{code}","message":{message:?},"hint":{hint}}}}}"#))
}

/// A document that is not JSON.
pub fn document(content_type: &str, body: &str) -> Reply {
    Reply::Full { status: 200, content_type: content_type.into(), body: body.into() }
}

/// A stream of JSON lines that ends after its records.
pub fn ndjson(records: &[&str]) -> Reply {
    Reply::Stream {
        content_type: "application/x-ndjson".into(),
        chunks: records.iter().map(|record| format!("{record}\n")).collect(),
        pause: Duration::ZERO,
        hold: None,
    }
}

/// A stream of JSON lines that stays open after its records.
pub fn ndjson_open(records: &[&str]) -> Reply {
    match ndjson(records) {
        Reply::Stream { content_type, chunks, pause, .. } => {
            Reply::Stream { content_type, chunks, pause, hold: Some(WAIT) }
        }
        other => other,
    }
}

/// A request as the test server received it.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    /// The path with its query string, as sent.
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl Request {
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or_default()
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.as_str())
    }

    pub fn json(&self) -> Value {
        serde_json::from_str(&self.body)
            .unwrap_or_else(|error| panic!("body {:?} is not JSON: {error}", self.body))
    }
}

struct Route {
    method: String,
    path: String,
    reply: Reply,
}

#[derive(Default)]
struct State {
    routes: Vec<Route>,
    requests: Vec<Request>,
}

/// A test server of the administration API on a port of the loopback interface chosen by the system.
pub struct ApiServer {
    address: SocketAddr,
    url: String,
    state: Arc<Mutex<State>>,
}

impl ApiServer {
    /// A server over plain HTTP.
    pub fn start() -> ApiServer {
        ApiServer::start_at("127.0.0.1:0").expect("bind a port")
    }

    /// A server over plain HTTP on `address`.
    pub fn start_at(address: &str) -> std::io::Result<ApiServer> {
        let listener = TcpListener::bind(address)?;
        let url = format!("http://{}", listener.local_addr()?);
        Ok(ApiServer::serve(listener, url, None))
    }

    /// A server over HTTPS with `certificate`.
    pub fn start_tls(certificate: &TestCertificate) -> ApiServer {
        let provider = Arc::new(ring_provider());
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(certificate.key_der.clone().into());
        let config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("TLS versions")
            .with_no_client_auth()
            .with_single_cert(vec![certificate.certificate_der.clone().into()], key)
            .expect("the server certificate");
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind a port");
        let url = format!("https://localhost:{}", listener.local_addr().expect("the address").port());
        ApiServer::serve(listener, url, Some(Arc::new(config)))
    }

    fn serve(listener: TcpListener, url: String, tls: Option<Arc<rustls::ServerConfig>>) -> ApiServer {
        let address = listener.local_addr().expect("the address");
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let Ok(connection) = connection else { continue };
                let (state, tls) = (Arc::clone(&shared), tls.clone());
                std::thread::spawn(move || match tls {
                    None => serve_connection(connection, &state),
                    Some(config) => {
                        let Ok(session) = rustls::ServerConnection::new(config) else { return };
                        serve_connection(rustls::StreamOwned::new(session, connection), &state);
                    }
                });
            }
        });
        ApiServer { address, url, state }
    }

    /// The address it listens on.
    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn url(&self) -> String {
        self.url.clone()
    }

    /// Answers `method path` (without query string) with `reply` from now on.
    pub fn on(&self, method: &str, path: &str, reply: Reply) -> &ApiServer {
        let mut state = self.state.lock().unwrap();
        state.routes.retain(|route| !(route.method == method && route.path == path));
        state.routes.push(Route { method: method.into(), path: path.into(), reply });
        self
    }

    /// The requests received so far, in order.
    pub fn requests(&self) -> Vec<Request> {
        self.state.lock().unwrap().requests.clone()
    }

    /// The only request received; fails when there is not exactly one.
    pub fn only(&self) -> Request {
        let requests = self.requests();
        assert_eq!(requests.len(), 1, "{requests:#?}");
        requests[0].clone()
    }

    pub fn clear(&self) {
        self.state.lock().unwrap().requests.clear();
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        202 => "Accepted",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        _ => "Status",
    }
}

fn serve_connection(stream: impl Read + Write, state: &Mutex<State>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = line.split_whitespace();
    let (method, target) =
        (parts.next().unwrap_or_default().to_owned(), parts.next().unwrap_or_default().to_owned());
    let mut headers = Vec::new();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).unwrap_or(0) == 0 {
            return;
        }
        let header = header.trim_end();
        if header.is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':') {
            headers.push((name.trim().to_owned(), value.trim().to_owned()));
        }
    }
    let length = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.parse::<usize>().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    if reader.read_exact(&mut body).is_err() {
        return;
    }
    let request = Request { method, target, headers, body: String::from_utf8_lossy(&body).into_owned() };
    let reply = {
        let mut state = state.lock().unwrap();
        let path = request.path().to_owned();
        state.requests.push(request.clone());
        state
            .routes
            .iter()
            .find(|route| route.method == request.method && route.path == path)
            .map(|route| route.reply.clone())
    };
    let reply = reply.unwrap_or_else(|| {
        error(404, "not_found", &format!("no route {} {}", request.method, request.path()), None)
    });
    let stream = reader.get_mut();
    match reply {
        Reply::Full { status, content_type, body } => {
            let head = format!(
                "HTTP/1.1 {status} {}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                reason(status),
                body.len()
            );
            let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(body.as_bytes()));
            let _ = stream.flush();
        }
        Reply::Stream { content_type, chunks, pause, hold } => {
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(head.as_bytes()).and_then(|()| stream.flush()).is_err() {
                return;
            }
            for chunk in chunks {
                std::thread::sleep(pause);
                let framed = format!("{:x}\r\n{chunk}\r\n", chunk.len());
                if stream.write_all(framed.as_bytes()).and_then(|()| stream.flush()).is_err() {
                    return;
                }
            }
            if let Some(hold) = hold {
                std::thread::sleep(hold);
            }
            let _ = stream.write_all(b"0\r\n\r\n").and_then(|()| stream.flush());
        }
        Reply::Silence { hold } => std::thread::sleep(hold),
    }
}

/// A self-signed certificate for `localhost` and `127.0.0.1`, with its PEM file.
pub struct TestCertificate {
    pub certificate_der: Vec<u8>,
    pub key_der: Vec<u8>,
    pub file: TempFile,
}

impl TestCertificate {
    pub fn generate() -> TestCertificate {
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let generated = rcgen::generate_simple_self_signed(names).expect("generate a certificate");
        let file = TempFile::new("anchor.pem", &generated.cert.pem());
        TestCertificate {
            certificate_der: generated.cert.der().to_vec(),
            key_der: generated.signing_key.serialize_der(),
            file,
        }
    }
}

/// A file in the temporary directory, removed on drop.
pub struct TempFile {
    pub path: PathBuf,
}

impl TempFile {
    pub fn new(name: &str, content: &str) -> TempFile {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("microrti-cli-{}-{unique}-{name}", std::process::id()));
        std::fs::write(&path, content).expect("write a temporary file");
        TempFile { path }
    }

    pub fn text(&self) -> String {
        self.path.display().to_string()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What a run of the tool gave.
#[derive(Debug)]
pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub elapsed: Duration,
}

impl Run {
    /// The standard output as one JSON document.
    pub fn json(&self) -> Value {
        serde_json::from_str(self.stdout.trim())
            .unwrap_or_else(|error| panic!("not JSON ({error}): {self:#?}"))
    }

    /// The standard output as JSON lines.
    pub fn json_lines(&self) -> Vec<Value> {
        self.stdout
            .lines()
            .map(|line| serde_json::from_str(line).unwrap_or_else(|error| panic!("{line}: {error}")))
            .collect()
    }

    /// The standard error as the JSON error object of `--json`.
    pub fn json_error(&self) -> Value {
        serde_json::from_str(self.stderr.trim())
            .unwrap_or_else(|error| panic!("not JSON ({error}): {self:#?}"))
    }

    pub fn lines(&self) -> Vec<&str> {
        self.stdout.lines().collect()
    }

    /// Checks exit status 0 and returns the run.
    #[track_caller]
    pub fn success(self) -> Run {
        assert_eq!(self.code, Some(0), "{self:#?}");
        assert!(!self.stderr.contains("panicked"), "{self:#?}");
        self
    }

    /// Checks the exit status and that nothing panicked.
    #[track_caller]
    pub fn exit(self, code: i32) -> Run {
        assert_eq!(self.code, Some(code), "{self:#?}");
        assert!(!self.stderr.contains("panicked"), "{self:#?}");
        self
    }
}

/// Gives a file or a directory the rights `mode`, on Unix.
pub fn private(path: &std::path::Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("set the rights");
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// A directory of token files (`MICRORTI_TOKEN_DIRECTORY`), removed on drop.
pub struct TokenDirectory {
    pub path: PathBuf,
}

impl TokenDirectory {
    pub fn new() -> TokenDirectory {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("microrti-cli-{}-{unique}-tokens", std::process::id()));
        std::fs::create_dir_all(&path).expect("make a temporary directory");
        private(&path, 0o700);
        TokenDirectory { path }
    }

    /// The file of the server at `address`.
    pub fn file(&self, address: SocketAddr) -> PathBuf {
        self.path.join(microrti_admin_proto::token_file::file_name(address))
    }

    /// Leaves `token` there, as a server at `address` does.
    pub fn leave(&self, address: SocketAddr, token: &str) {
        self.leave_octets(address, format!("{token}\n").as_bytes());
    }

    /// Leaves a file with that content.
    pub fn leave_octets(&self, address: SocketAddr, content: &[u8]) {
        let file = self.file(address);
        std::fs::write(&file, content).expect("write a token file");
        private(&file, 0o600);
    }

    /// Runs the tool with this directory.
    pub fn run(&self, arguments: &[&str]) -> Run {
        self.run_with(arguments, &[])
    }

    /// Runs the tool with this directory and other environment variables.
    pub fn run_with(&self, arguments: &[&str], variables: &[(&str, &str)]) -> Run {
        let mut command = command(arguments);
        command.envs(variables.iter().copied()).env("MICRORTI_TOKEN_DIRECTORY", &self.path);
        run_command(command)
    }
}

impl Drop for TokenDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The tool with a clean environment: none of its variables, no update check, and no token of a server that
/// runs on this host.
pub fn command(arguments: &[&str]) -> Command {
    let mut command = Command::new(CLI);
    command.args(arguments);
    for variable in ["MICRORTI_RTI", "MICRORTI_TOKEN", "MICRORTI_CLI_FORMAT", "MICRORTI_PASSWORD", "RUST_LOG"]
    {
        command.env_remove(variable);
    }
    command.env("MICRORTI_NO_UPDATE_CHECK", "1");
    command.env("MICRORTI_TOKEN_DIRECTORY", std::env::temp_dir().join("microrti-cli-no-tokens-here"));
    command
}

/// Runs the tool to its end, within [`WAIT`].
pub fn run(arguments: &[&str]) -> Run {
    run_command(command(arguments))
}

/// Runs the tool with extra environment variables.
pub fn run_with(arguments: &[&str], variables: &[(&str, &str)]) -> Run {
    let mut command = command(arguments);
    for (name, value) in variables {
        command.env(name, value);
    }
    run_command(command)
}

pub fn run_command(mut command: Command) -> Run {
    let started = Instant::now();
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start microrti-cli");
    let (status, stdout, stderr) = finish(child);
    Run { code: status.code(), stdout, stderr, elapsed: started.elapsed() }
}

/// Waits for a child within [`WAIT`] (killed after it) and collects its outputs.
pub fn finish(mut child: Child) -> (ExitStatus, String, String) {
    let mut stdout = child.stdout.take().expect("stdout");
    let mut stderr = child.stderr.take().expect("stderr");
    let out = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let err = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait for microrti-cli") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("microrti-cli did not end within {WAIT:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    (status, out.join().unwrap_or_default(), err.join().unwrap_or_default())
}

/// The usual options: the test server, the token in a file, JSON output.
pub struct Options {
    pub url: String,
    pub token: TempFile,
}

impl Options {
    pub fn new(server: &ApiServer) -> Options {
        Options::of(server.url())
    }

    /// The options for the server at `url`.
    pub fn of(url: String) -> Options {
        Options { url, token: TempFile::new("token", &format!("{TOKEN}\n")) }
    }

    /// `--rti URL --token-file FILE`, then `arguments`.
    pub fn args<'a>(&'a self, arguments: &[&'a str]) -> Vec<&'a str> {
        let mut all = vec!["--rti", self.url.as_str(), "--token-file", self.token.path.to_str().unwrap()];
        all.extend_from_slice(arguments);
        all
    }
}

/// A port of the loopback interface where nothing listens, as long as this lives. It is the port of the client
/// side of a connection: one that is bound and released may be given to the server of another test.
pub struct ClosedPort {
    client: TcpStream,
    _server: TcpStream,
}

impl ClosedPort {
    pub fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let client = TcpStream::connect(listener.local_addr().expect("address")).expect("connect");
        let (server, _) = listener.accept().expect("accept");
        ClosedPort { client, _server: server }
    }

    pub fn number(&self) -> u16 {
        self.client.local_addr().expect("address").port()
    }
}

/// Connects to `address` and closes at once: whether something listens.
pub fn listening(address: &str) -> bool {
    TcpStream::connect(address).is_ok()
}
