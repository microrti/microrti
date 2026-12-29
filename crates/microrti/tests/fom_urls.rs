//! End-to-end: FOM modules and MIMs named by URL (12.13.3.3 a) 1)), read by the `microrti` server and by
//! the embedded RTI of `microrti-client`, which share the reader (`FomUrlReader`) and its settings: every
//! scenario runs against both. By default every `file:`, `http:` and `https:` URL is read; with
//! `fom_urls = "none"` none; with `fom_url_directory` only the files of that directory. A module that
//! cannot be read is `CouldNotOpenFOM` / `ErrorReadingFOM` (the MIM exceptions for a MIM, 4.5.5, 4.11.5),
//! raised where the module ranks among the exceptions of the service; nothing is read for a service that
//! fails before its modules; a slow download holds the federate that asked for it, never the others.
//!
//! HTTP and HTTPS come from a small server of this file on the loopback interface (port 0), whose
//! certificate a certificate authority of the test issued; the RTI trusts it through
//! `fom_url_root_certificates`. The command line, `check-config` and the log are in `binary.rs`, what the
//! engine does with what was read in `crates/microrti-engine/tests/fom_urls.rs`.
#![cfg(unix)]

use crate::common;

use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use common::{Connect, Federate, TempFile, WAIT};
use microrti::{
    FomUrlPolicy, FomUrls, Rti, RtiConfig, RtiServer, RunningServer, ServerSettings, TransportKind,
};
use microrti_client::embedded::EmbeddedRti;
use microrti_client::{ExceptionKind, FomModule, ResignAction, RtiError, RtiResult};

const RESTAURANT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
const EXTENSION: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantExtensionFOMmodule-2025.xml");
const MIM: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/HLAstandardMIM-2025.xml");

/// The largest module read by URL, in bytes (`FomUrlReader::MAX_MODULE_SIZE`).
const MAX_MODULE_SIZE: u64 = 8 * 1024 * 1024;

const NOT_A_URL: &str = "not a URL: write a file:, http: or https: URL, or send the content of the module";

/// A small module.
const TINY: &str = r#"<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <objects><objectClass><name>HLAobjectRoot</name>
    <objectClass><name>Tiny</name><sharing>PublishSubscribe</sharing>
      <attribute><name>Size</name><dataType>HLAinteger32BE</dataType>
        <transportation>HLAreliable</transportation><order>Receive</order></attribute>
    </objectClass>
  </objectClass></objects>
</objectModel>"#;

/// How many calls the RTI reads for at once (`FomUrlReader::MAX_READING_CALLS`).
const READING_CALLS: usize = 8;

/// The small module, padded to 7 MiB, under the limit of a module read by URL: long for the RTI to
/// execute.
fn padded() -> &'static str {
    static PADDED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    PADDED.get_or_init(|| TINY.replacen("<objects>", &format!("<!--{}--><objects>", " ".repeat(7 << 20)), 1))
}

/// True when `condition` keeps holding for `window`: a witness that something does NOT happen, for a
/// fault that would show at once. A loaded machine can only make it miss a fault, never fail correct code.
fn holds_for(window: Duration, condition: impl Fn() -> bool) -> bool {
    let end = std::time::Instant::now() + window;
    while std::time::Instant::now() < end {
        if !condition() {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    condition()
}

// ---------------------------------------------------------------------------------------------------
// files, names, errors

/// A directory of its own in the temporary directory of the system (behind a symbolic link on macOS:
/// `/var` is `/private/var`), removed with its content on drop.
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> TempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("microrti-urls-{}-{unique}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create a temporary directory");
        TempDir { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Permissions a test took away would stop the removal.
        for file in ["outside/Secret.xml", "foms/Locked.xml"] {
            let _ = fs::set_permissions(self.path.join(file), fs::Permissions::from_mode(0o644));
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn text(path: &Path) -> String {
    path.display().to_string()
}

fn copy(from: &str, to: &Path) {
    fs::copy(from, to).unwrap_or_else(|error| panic!("copy {from} to {}: {error}", to.display()));
}

/// The `file:` URL of an absolute path.
fn file_url(path: &Path) -> String {
    format!("file://{}", text(path).replace('%', "%25").replace(' ', "%20"))
}

/// A federation execution name nobody used yet.
fn unique() -> String {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    format!("F{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

/// The message of an exception about `url` as `role` ("FOM module" or "MIM").
fn message(kind: ExceptionKind, role: &str, url: &str, reason: &str) -> String {
    let verb = match kind {
        ExceptionKind::CouldNotOpenFOM | ExceptionKind::CouldNotOpenMIM => "could not open",
        _ => "error reading",
    };
    format!("{verb} {role} '{url}': {reason}")
}

/// The service failed with `kind`, and its message, about `url`, holds `reason`.
#[track_caller]
fn assert_fails(
    context: &str,
    result: RtiResult<()>,
    kind: ExceptionKind,
    url: &str,
    reason: &str,
) -> RtiError {
    let error = match result {
        Ok(()) => panic!("{context}: {url} was accepted"),
        Err(error) => error,
    };
    assert_eq!(error.kind, kind, "{context}: {url}: {error}");
    let role = if matches!(kind, ExceptionKind::CouldNotOpenMIM | ExceptionKind::ErrorReadingMIM) {
        "MIM"
    } else {
        "FOM module"
    };
    let start = message(kind, role, url, "");
    assert!(
        error.message.starts_with(&start),
        "{context}: `{}` does not begin with `{start}`",
        error.message
    );
    assert!(error.message.contains(reason), "{context}: `{}` lacks `{reason}`", error.message);
    error
}

/// The refusal of a policy, exactly.
#[track_caller]
fn assert_refused(context: &str, result: RtiResult<()>, kind: ExceptionKind, url: &str) {
    let error = assert_fails(context, result, kind, url, FomUrlPolicy::REFUSAL);
    let role = if kind == ExceptionKind::CouldNotOpenMIM { "MIM" } else { "FOM module" };
    assert_eq!(error.message, message(kind, role, url, FomUrlPolicy::REFUSAL), "{context}");
}

// ---------------------------------------------------------------------------------------------------
// a web server for FOM modules

/// A certificate authority of the test and the certificate it issued for `localhost` and `127.0.0.1`.
struct Authority {
    /// The certificate of the authority, in PEM: what the RTI is told to trust.
    pem: String,
    tls: Arc<rustls::ServerConfig>,
    issuer: Arc<rcgen::CertifiedIssuer<'static, rcgen::KeyPair>>,
}

impl Authority {
    fn new() -> Authority {
        let mut params = rcgen::CertificateParams::new(Vec::<String>::new()).unwrap();
        params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        let issuer = Arc::new(
            rcgen::CertifiedIssuer::self_signed(params, rcgen::KeyPair::generate().unwrap()).unwrap(),
        );
        let tls = issue(&issuer, &["localhost", "127.0.0.1"]);
        Authority { pem: issuer.pem(), tls, issuer }
    }

    /// A certificate of the same authority, for other names.
    fn for_names(&self, names: &[&str]) -> Authority {
        Authority { pem: self.pem.clone(), tls: issue(&self.issuer, names), issuer: Arc::clone(&self.issuer) }
    }
}

/// The TLS settings of a server with a certificate of `issuer` for `names`.
fn issue(
    issuer: &rcgen::CertifiedIssuer<'static, rcgen::KeyPair>,
    names: &[&str],
) -> Arc<rustls::ServerConfig> {
    let key = rcgen::KeyPair::generate().unwrap();
    let names = names.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>();
    let leaf = rcgen::CertificateParams::new(names).unwrap().signed_by(&key, issuer).unwrap();
    let key = rustls::pki_types::PrivatePkcs8KeyDer::from(key.serialize_der());
    let tls = rustls::ServerConfig::builder_with_provider(Arc::new(common::ring_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![leaf.der().clone()], key.into())
        .unwrap();
    Arc::new(tls)
}

struct WebState {
    /// The request targets received, in order.
    requests: Mutex<Vec<String>>,
    stopped: AtomicBool,
    /// Told when a request for `/slow` arrives; its answer waits for `release`.
    arrived: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
    /// Answers sent to `/slow` and `/padded`.
    answered: AtomicUsize,
}

/// A small HTTP/1.1 server on the loopback interface, plain or over TLS, one request per connection:
///
/// * `/Restaurant.xml`, `/Extension.xml`, `/Mim.xml`: the modules of the repository;
/// * `/redirect`: to `/Restaurant.xml`; `/loop`: to itself; `/go?<url>`: to `<url>`;
/// * `/huge-announced`: a `Content-Length` beyond the largest module, and nothing more; `/huge-streamed`:
///   more than the largest module, without a length;
/// * `/silent`: no answer at all; `/stall`: the head of an answer and ten bytes of its body;
/// * `/slow`: the Restaurant module, once [`WebServer::release`] is called;
/// * `/Tiny.xml`: a small module; `/location`: a redirection whose location is malformed and holds a
///   secret; `/tag`: a document that is not well-formed, with a secret name;
/// * anything else: 404. The query of a target only tells requests apart.
struct WebServer {
    address: SocketAddr,
    secure: bool,
    state: Arc<WebState>,
    arrived: Mutex<mpsc::Receiver<()>>,
    release: mpsc::Sender<()>,
}

impl WebServer {
    fn start(tls: Option<&Authority>) -> WebServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the web server");
        let address = listener.local_addr().unwrap();
        let (arrived_sender, arrived) = mpsc::channel();
        let (release, release_receiver) = mpsc::channel();
        let state = Arc::new(WebState {
            requests: Mutex::new(Vec::new()),
            stopped: AtomicBool::new(false),
            arrived: Mutex::new(arrived_sender),
            release: Mutex::new(release_receiver),
            answered: AtomicUsize::new(0),
        });
        let config = tls.map(|authority| Arc::clone(&authority.tls));
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                if shared.stopped.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = stream else { continue };
                let (state, config) = (Arc::clone(&shared), config.clone());
                std::thread::spawn(move || handle(stream, config, &state));
            }
        });
        WebServer { address, secure: tls.is_some(), state, arrived: Mutex::new(arrived), release }
    }

    fn url(&self, target: &str) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://{}{target}", self.address)
    }

    /// The URL with `localhost` as host, which the certificate names too.
    fn url_by_name(&self, target: &str) -> String {
        let scheme = if self.secure { "https" } else { "http" };
        format!("{scheme}://localhost:{}{target}", self.address.port())
    }

    fn requests(&self) -> Vec<String> {
        self.state.requests.lock().unwrap().clone()
    }

    /// Waits until a request for `/slow` has arrived; panics after [`WAIT`].
    fn wait_for_slow(&self) {
        self.arrived.lock().unwrap().recv_timeout(WAIT).expect("the request for /slow arrives");
    }

    /// The answers sent to `/slow` and `/padded` so far.
    fn answered(&self) -> usize {
        self.state.answered.load(Ordering::SeqCst)
    }

    /// Lets one request for `/slow` be answered.
    fn release(&self) {
        let _ = self.release.send(());
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        self.state.stopped.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.address);
    }
}

fn handle(stream: TcpStream, tls: Option<Arc<rustls::ServerConfig>>, state: &WebState) {
    let _ = stream.set_read_timeout(Some(WAIT));
    match tls {
        None => {
            let mut stream = stream;
            serve(&mut stream, state);
        }
        Some(config) => {
            let Ok(connection) = rustls::ServerConnection::new(config) else { return };
            let mut stream = rustls::StreamOwned::new(connection, stream);
            serve(&mut stream, state);
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    }
}

fn serve(stream: &mut (impl Read + Write), state: &WebState) {
    let mut head = Vec::new();
    let mut byte = [0_u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match stream.read(&mut byte) {
            Ok(1) if head.len() < 16 * 1024 => head.push(byte[0]),
            _ => return,
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let target = head.split_whitespace().nth(1).unwrap_or_default().to_owned();
    state.requests.lock().unwrap().push(target.clone());
    let module = |stream: &mut dyn Write, path: &str| {
        let body = fs::read(path).unwrap();
        let _ =
            write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
        let _ = stream.write_all(&body);
    };
    let redirect = |stream: &mut dyn Write, to: &str| {
        let _ = write!(
            stream,
            "HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
    };
    // Waits until the client goes away.
    let hold = |stream: &mut dyn Read| {
        let mut buffer = [0_u8; 64];
        while matches!(stream.read(&mut buffer), Ok(read) if read > 0) {}
    };
    // The query only tells requests apart, except for `/go`.
    let path =
        if target.starts_with("/go?") { target.as_str() } else { target.split('?').next().unwrap_or("") };
    match path {
        "/Restaurant.xml" => module(stream, RESTAURANT),
        "/Tiny.xml" => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{TINY}", TINY.len());
        }
        "/location" => {
            let _ = write!(
                stream,
                "HTTP/1.1 302 Found\r\nLocation: http://exa mple.invalid/?token=SECRET-TOKEN\r\n\
                 Content-Length: 0\r\n\r\n"
            );
        }
        "/tag" => {
            let body = "<a>\n<SECRET-TAG></a>";
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        }
        "/Extension.xml" => module(stream, EXTENSION),
        "/Mim.xml" => module(stream, MIM),
        "/redirect" => redirect(stream, "/Restaurant.xml"),
        "/loop" => redirect(stream, "/loop"),
        go if go.starts_with("/go?") => redirect(stream, &go[4..]),
        "/huge-announced" => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", MAX_MODULE_SIZE + 1);
        }
        "/huge-streamed" => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n");
            let chunk = vec![b'<'; 1024 * 1024];
            let mut sent = 0;
            while sent <= MAX_MODULE_SIZE && stream.write_all(&chunk).is_ok() {
                sent += chunk.len() as u64;
            }
        }
        "/silent" => hold(stream),
        "/stall" => {
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n<objectMod");
            let _ = stream.flush();
            hold(stream);
        }
        "/slow" => {
            let _ = state.arrived.lock().unwrap().send(());
            if state.release.lock().unwrap().recv_timeout(WAIT).is_ok() {
                module(stream, RESTAURANT);
                let _ = stream.flush();
                state.answered.fetch_add(1, Ordering::SeqCst);
            }
        }
        "/padded" => {
            let body = padded();
            let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
            state.answered.fetch_add(1, Ordering::SeqCst);
        }
        _ => {
            let _ =
                write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }
    let _ = stream.flush();
}

// ---------------------------------------------------------------------------------------------------
// the two RTIs

/// What the RTI is told about the modules named by URL, the same for the server and the embedded RTI.
#[derive(Clone)]
struct Setup {
    urls: FomUrls,
    timeout: Duration,
    /// The certificates https servers are verified against, in PEM.
    roots: Option<String>,
}

impl Setup {
    /// The defaults, with the authority of the test trusted.
    fn trusting(authority: &Authority) -> Setup {
        Setup { urls: FomUrls::All, timeout: Duration::from_secs(30), roots: Some(authority.pem.clone()) }
    }

    fn with_urls(mut self, urls: FomUrls) -> Setup {
        self.urls = urls;
        self
    }

    fn settings(&self, roots: Option<&TempFile>) -> ServerSettings {
        let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
        settings.fom_urls = self.urls.clone();
        settings.fom_url_timeout = self.timeout;
        settings.fom_url_root_certificates = roots.map(|file| file.path.clone());
        settings
    }
}

enum Kind {
    Server(RunningServer),
    Embedded(EmbeddedRti),
}

/// The server or the embedded RTI, set up from a [`Setup`]: the server reads its settings, the embedded
/// RTI gets the reader the same settings give.
struct Host {
    kind: Kind,
    _roots: Option<TempFile>,
}

impl Host {
    fn both(setup: &Setup) -> [Host; 2] {
        Host::both_with(setup, || Rti::new(RtiConfig::default()))
    }

    fn both_with(setup: &Setup, engine: impl Fn() -> Rti) -> [Host; 2] {
        [Host::server(setup, engine()), Host::embedded(setup, engine())]
    }

    fn server(setup: &Setup, engine: Rti) -> Host {
        let roots = setup.roots.as_deref().map(|pem| TempFile::new("roots.pem", pem));
        let server =
            RtiServer::start_with_rti(setup.settings(roots.as_ref()), engine).expect("start the RTI server");
        Host { kind: Kind::Server(server), _roots: roots }
    }

    fn embedded(setup: &Setup, engine: Rti) -> Host {
        let roots = setup.roots.as_deref().map(|pem| TempFile::new("roots.pem", pem));
        let reader = setup.settings(roots.as_ref()).fom_url_reader().expect("the reader of the settings");
        let embedded = EmbeddedRti::from_rti(engine, Duration::from_millis(50));
        embedded.set_fom_url_reader(reader);
        Host { kind: Kind::Embedded(embedded), _roots: roots }
    }

    fn name(&self) -> &'static str {
        match self.kind {
            Kind::Server(_) => "server",
            Kind::Embedded(_) => "embedded",
        }
    }

    fn federate(&self) -> Federate {
        match &self.kind {
            Kind::Server(server) => Federate::connect(&server.local_endpoint(TransportKind::Tcp).unwrap()),
            Kind::Embedded(embedded) => {
                Connect::to("embedded:").connect_with(embedded.ambassador()).expect("connect")
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// by default

#[test]
fn by_default_file_http_and_https_urls_are_read() {
    let authority = Authority::new();
    let web = WebServer::start(None);
    let secure = WebServer::start(Some(&authority));
    // A file outside any directory the RTI was told about.
    let anywhere = TempDir::new("anywhere");
    let module = anywhere.path.join("Lunch module.xml");
    copy(RESTAURANT, &module);
    let restaurant = fs::canonicalize(RESTAURANT).unwrap();
    for host in Host::both(&Setup::trusting(&authority)) {
        let federate = host.federate();
        let rti = &federate.rti;
        for url in [
            file_url(&module),
            format!("file://localhost{}", text(&restaurant)),
            format!("FILE:{}", text(&restaurant)),
            web.url("/Restaurant.xml"),
            web.url("/redirect"),
            secure.url("/Restaurant.xml"),
            secure.url_by_name("/Restaurant.xml"),
            secure.url(&format!("/go?{}", secure.url("/Restaurant.xml"))),
            web.url(&format!("/go?{}", secure.url("/Restaurant.xml"))),
        ] {
            let created = rti.create_federation_execution(&unique(), &FomModule::url(&url));
            created.unwrap_or_else(|error| panic!("{}: {url}: {error}", host.name()));
        }
        // The MIM by https, a FOM module by http; then Join with a module by https.
        let lunch = unique();
        let modules = [FomModule::url(web.url("/Restaurant.xml"))];
        rti.create_federation_execution_with_mim(&lunch, &modules, &FomModule::url(secure.url("/Mim.xml")))
            .unwrap();
        let guest = host.federate();
        let extension = [FomModule::url(secure.url("/Extension.xml"))];
        guest.rti.join_federation_execution_with_modules("guest", &lunch, &extension).unwrap();
        guest
            .rti
            .get_object_class_handle("HLAobjectRoot.Food.Drink.Soda")
            .expect("the class of the extension");
        guest.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
    }
    // Each RTI asked for them, the redirection followed.
    let asked = web.requests();
    assert_eq!(asked.iter().filter(|target| *target == "/redirect").count(), 2, "{asked:?}");
    assert_eq!(asked.iter().filter(|target| *target == "/Restaurant.xml").count(), 6, "{asked:?}");
    let asked = secure.requests();
    assert_eq!(asked.iter().filter(|target| *target == "/Mim.xml").count(), 2, "{asked:?}");
    assert_eq!(asked.iter().filter(|target| *target == "/Restaurant.xml").count(), 8, "{asked:?}");
}

#[test]
fn by_default_what_cannot_be_read_has_its_exception() {
    let authority = Authority::new();
    let web = WebServer::start(None);
    let secure = WebServer::start(Some(&authority));
    let base = TempDir::new("unreadable");
    fs::create_dir(base.path.join("sub")).unwrap();
    let huge = fs::File::create(base.path.join("huge.xml")).unwrap();
    huge.set_len(MAX_MODULE_SIZE + 1).unwrap();
    // Nothing listens on the port of the client side of a connection, and no other test is given it.
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let _server = listener.accept().unwrap();
    drop(listener);
    let closed = client.local_addr().unwrap();
    let restaurant = fs::canonicalize(RESTAURANT).unwrap();
    use ExceptionKind::{CouldNotOpenFOM, CouldNotOpenMIM, ErrorReadingFOM, ErrorReadingMIM};
    let cases: Vec<(String, ExceptionKind, &str)> = vec![
        (text(&restaurant), CouldNotOpenFOM, NOT_A_URL),
        ("fom/RestaurantFOMmodule-2025.xml".to_owned(), CouldNotOpenFOM, NOT_A_URL),
        ("C:\\fom\\Restaurant.xml".to_owned(), CouldNotOpenFOM, NOT_A_URL),
        (String::new(), CouldNotOpenFOM, "the URL is empty"),
        (
            "ftp://127.0.0.1/Restaurant.xml".to_owned(),
            CouldNotOpenFOM,
            "the URL scheme 'ftp' is not supported",
        ),
        ("file:RestaurantFOMmodule-2025.xml".to_owned(), CouldNotOpenFOM, "names a relative path"),
        ("file://elsewhere/Restaurant.xml".to_owned(), CouldNotOpenFOM, "names the host 'elsewhere'"),
        (file_url(&base.path.join("missing.xml")), CouldNotOpenFOM, "No such file or directory"),
        (file_url(&base.path.join("sub")), ErrorReadingFOM, "not a regular file"),
        ("file:///dev/null".to_owned(), ErrorReadingFOM, "not a regular file"),
        ("file:///dev/zero".to_owned(), ErrorReadingFOM, "not a regular file"),
        (file_url(&base.path.join("huge.xml")), ErrorReadingFOM, "larger than 8388608 bytes"),
        (web.url("/missing.xml"), CouldNotOpenFOM, "the server answered with the HTTP status 404"),
        (web.url("/loop"), CouldNotOpenFOM, "more than 5 redirections"),
        (web.url("/huge-announced"), ErrorReadingFOM, "larger than 8388608 bytes"),
        (format!("http://{closed}/Restaurant.xml"), CouldNotOpenFOM, "refused"),
        // A redirection never reads a file of the host of the RTI (the HTTP client takes a `file:` location
        // for a path of the same server), and never leads from https to http.
        (web.url(&format!("/go?{}", file_url(&restaurant))), CouldNotOpenFOM, ""),
        (secure.url(&format!("/go?{}", web.url("/Restaurant.xml"))), CouldNotOpenFOM, "from https to http"),
    ];
    for host in Host::both(&Setup::trusting(&authority)) {
        let federate = host.federate();
        let rti = &federate.rti;
        for (url, kind, reason) in &cases {
            let result = rti.create_federation_execution(&unique(), &FomModule::url(url));
            assert_fails(host.name(), result, *kind, url, reason);
        }
        // The MIM, and the modules of a Join.
        let restaurant = [FomModule::file(RESTAURANT)];
        let with_mim = |url: &str| {
            rti.create_federation_execution_with_mim(&unique(), &restaurant, &FomModule::url(url))
        };
        let missing = file_url(&base.path.join("missing.xml"));
        assert_fails(host.name(), with_mim(&missing), CouldNotOpenMIM, &missing, "No such file or directory");
        let directory = file_url(&base.path.join("sub"));
        assert_fails(host.name(), with_mim(&directory), ErrorReadingMIM, &directory, "not a regular file");
        let gone = web.url("/Mim.xml.gone");
        assert_fails(host.name(), with_mim(&gone), CouldNotOpenMIM, &gone, "HTTP status 404");
        let lunch = unique();
        rti.create_federation_execution(&lunch, &restaurant[0]).unwrap();
        let guest = host.federate();
        let join = |url: &str| {
            guest
                .rti
                .join_federation_execution_with_modules("guest", &lunch, &[FomModule::url(url)])
                .map(drop)
        };
        assert_fails(host.name(), join(&gone), CouldNotOpenFOM, &gone, "HTTP status 404");
        assert_fails(host.name(), join(&directory), ErrorReadingFOM, &directory, "not a regular file");
        assert_fails(host.name(), join("Extension.xml"), CouldNotOpenFOM, "Extension.xml", NOT_A_URL);
    }
    // At most five redirections were followed: six requests for `/loop` by each RTI.
    let looped = web.requests().iter().filter(|target| *target == "/loop").count();
    assert_eq!(looped, 2 * 6, "{:?}", web.requests());
    // Nothing went to the plain server from the https redirection.
    let downgraded = web.requests().iter().filter(|target| *target == "/Restaurant.xml").count();
    assert_eq!(downgraded, 0, "{:?}", web.requests());
}

/// A named pipe is refused without being opened: opening it would wait for a writer.
#[test]
fn by_default_a_named_pipe_is_refused_without_waiting() {
    let base = TempDir::new("pipe");
    let pipe = base.path.join("module.xml");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status().expect("run mkfifo");
    assert!(made.success(), "mkfifo failed");
    let url = file_url(&pipe);
    for host in Host::both(&Setup { urls: FomUrls::All, timeout: Duration::from_secs(30), roots: None }) {
        let federate = host.federate();
        let (done, outcome) = mpsc::channel();
        let attempt = url.clone();
        let rti = federate.rti.clone();
        std::thread::spawn(move || {
            let _ = done.send(rti.create_federation_execution(&unique(), &FomModule::url(&attempt)));
        });
        let Ok(result) = outcome.recv_timeout(WAIT) else {
            // Free the thread that waits in the pipe before failing.
            let _ = fs::OpenOptions::new().write(true).open(&pipe);
            panic!("{}: the RTI waits on a named pipe", host.name());
        };
        assert_fails(host.name(), result, ExceptionKind::ErrorReadingFOM, &url, "not a regular file");
    }
}

/// More than the largest module, without announcing it: the download stops at the limit.
#[test]
fn by_default_a_download_stops_at_the_largest_module() {
    let web = WebServer::start(None);
    let url = web.url("/huge-streamed");
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    for host in Host::both(&setup) {
        let federate = host.federate();
        let result = federate.rti.create_federation_execution(&unique(), &FomModule::url(&url));
        assert_fails(host.name(), result, ExceptionKind::ErrorReadingFOM, &url, "larger than 8388608 bytes");
    }
}

/// An https server is verified: against the trust store of the system unless the RTI is given
/// certificates, and then against them only.
#[test]
fn an_https_server_the_rti_does_not_trust_is_refused() {
    let authority = Authority::new();
    let secure = WebServer::start(Some(&authority));
    let url = secure.url("/Restaurant.xml");
    let other = Authority::new();
    for setup in
        [Setup { urls: FomUrls::All, timeout: Duration::from_secs(30), roots: None }, Setup::trusting(&other)]
    {
        for host in Host::both(&setup) {
            let federate = host.federate();
            let result = federate.rti.create_federation_execution(&unique(), &FomModule::url(&url));
            let error = assert_fails(host.name(), result, ExceptionKind::CouldNotOpenFOM, &url, "");
            assert!(error.message.to_lowercase().contains("certificate"), "{}: {error}", host.name());
        }
    }
    assert!(secure.requests().is_empty(), "no request without a trusted server: {:?}", secure.requests());
}

/// A server that does not answer, or stops in the middle of its answer: the RTI gives up after
/// `fom_url_timeout`. The servers never answer, so the time limit only bounds the wait.
#[test]
fn a_server_that_does_not_answer_in_time() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_millis(300), roots: None };
    for host in Host::both(&setup) {
        let federate = host.federate();
        let silent = web.url("/silent");
        let result = federate.rti.create_federation_execution(&unique(), &FomModule::url(&silent));
        let reason = "no answer within the time limit of the call (300ms)";
        assert_fails(host.name(), result, ExceptionKind::CouldNotOpenFOM, &silent, reason);
        let stall = web.url("/stall");
        let result = federate.rti.create_federation_execution(&unique(), &FomModule::url(&stall));
        let reason = "the download did not end within the time limit of the call (300ms)";
        assert_fails(host.name(), result, ExceptionKind::ErrorReadingFOM, &stall, reason);
        // One time limit for the whole call: the first silent server takes all of it, and the second
        // module is not even requested.
        let (first, second) = (web.url(&format!("/silent?first-{}", host.name())), web.url("/silent?second"));
        let modules = [FomModule::url(&first), FomModule::url(&second)];
        let result = federate.rti.create_federation_execution_with_modules(&unique(), &modules);
        assert_fails(host.name(), result, ExceptionKind::CouldNotOpenFOM, &first, "no answer within");
        let asked = web.requests();
        assert!(asked.contains(&format!("/silent?first-{}", host.name())), "{asked:?}");
        assert!(!asked.contains(&"/silent?second".to_owned()), "{}: {asked:?}", host.name());
    }
}

// ---------------------------------------------------------------------------------------------------
// the limits of one call and of the RTI

/// One call reads at most 64 modules named by URL: the 65th is not read.
#[test]
fn one_call_reads_at_most_64_urls() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    for host in Host::both(&setup) {
        let federate = host.federate();
        let urls: Vec<String> = (0..65).map(|n| web.url(&format!("/Tiny.xml?{}-{n}", host.name()))).collect();
        let modules: Vec<FomModule> = urls.iter().map(FomModule::url).collect();
        let result = federate.rti.create_federation_execution_with_modules(&unique(), &modules);
        let reason = "more than 64 modules named by URL in one call: this one is not read";
        assert_fails(host.name(), result, ExceptionKind::CouldNotOpenFOM, &urls[64], reason);
        let asked = web.requests().iter().filter(|target| target.contains(host.name())).count();
        assert_eq!(asked, 64, "{}", host.name());
        federate.rti.create_federation_execution_with_modules(&unique(), &modules[..64]).expect("64 modules");
    }
}

/// One call reads at most 16 MiB, all its modules together, whatever spellings of one file it uses: the
/// memory the RTI gives one call stays bounded. Here 24 spellings of a valid module of 6 MiB: the first two
/// are read, the third already does not fit.
#[test]
fn one_call_reads_at_most_16_mib() {
    let base = TempDir::new("memory");
    let big = base.path.join("big.xml");
    let padding = " ".repeat(6 * 1024 * 1024);
    fs::write(&big, TINY.replacen("<objects>", &format!("<!--{padding}--><objects>"), 1)).unwrap();
    let spellings: Vec<String> =
        (0..24).map(|n| format!("file://{}/{}big.xml", text(&base.path), "./".repeat(n))).collect();
    let modules: Vec<FomModule> = spellings.iter().map(FomModule::url).collect();
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    for host in Host::both(&setup) {
        let federate = host.federate();
        federate.rti.create_federation_execution_with_modules(&unique(), &modules[..2]).expect("two fit");
        let result = federate.rti.create_federation_execution_with_modules(&unique(), &modules);
        let reason = "the modules named by URL in one call are larger than 16777216 bytes together";
        assert_fails(host.name(), result, ExceptionKind::ErrorReadingFOM, &spellings[2], reason);
    }
}

/// The RTI reads for at most 8 calls at once, on threads of its own; the calls beyond wait in turn,
/// within their time limit, and are read when a reader is free. A federate that sends its modules by
/// content is served meanwhile.
#[test]
fn the_rti_reads_for_eight_calls_at_once() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    for host in Host::both(&setup) {
        let slow = |target: &str| target.starts_with(&format!("/slow?{}", host.name()));
        let federates: Vec<Federate> = (0..=READING_CALLS).map(|_| host.federate()).collect();
        let (created, outcomes) = mpsc::channel();
        for (n, federate) in federates.iter().enumerate() {
            let (rti, url, created) =
                (federate.rti.clone(), web.url(&format!("/slow?{}-{n}", host.name())), created.clone());
            std::thread::spawn(move || {
                let _ = created.send(rti.create_federation_execution(&unique(), &FomModule::url(&url)));
            });
        }
        for _ in 0..READING_CALLS {
            web.wait_for_slow();
        }
        // Eight are read; a federate that sends its module by content is served at once.
        let content = host.federate();
        content.rti.create_federation_execution(&unique(), &FomModule::file(RESTAURANT)).expect("served");
        let reading = web.requests().iter().filter(|target| slow(target)).count();
        assert_eq!(reading, READING_CALLS, "{}: {:?}", host.name(), web.requests());
        // One reader frees: the ninth call is read, then all end.
        web.release();
        web.wait_for_slow();
        for _ in 0..READING_CALLS {
            web.release();
        }
        for _ in 0..=READING_CALLS {
            outcomes.recv_timeout(WAIT).expect("every call ends").expect("its federation execution");
        }
    }
}

/// The reviewer's scenario at a smaller scale: many federates each name a module on a server that never
/// answers. Eight are read, the others wait without a thread; a federate that sends its module by content
/// is served at once, and the server shuts down without waiting for a download.
#[test]
fn silent_servers_hold_neither_the_rti_nor_its_shutdown() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(30), roots: None };
    let host = Host::server(&setup, Rti::new(RtiConfig::default()));
    let federates: Vec<Federate> = (0..40).map(|_| host.federate()).collect();
    for (n, federate) in federates.iter().enumerate() {
        let (rti, url) = (federate.rti.clone(), web.url(&format!("/silent?many-{n}")));
        std::thread::spawn(move || rti.create_federation_execution(&unique(), &FomModule::url(&url)));
    }
    let silent = || web.requests().iter().filter(|target| target.starts_with("/silent?many")).count();
    common::wait_until("eight downloads", || silent() == READING_CALLS);
    let content = host.federate();
    content.rti.create_federation_execution(&unique(), &FomModule::file(RESTAURANT)).expect("served");
    content.rti.join_federation_execution("test", &unique()).unwrap_err();
    assert_eq!(silent(), READING_CALLS, "never more than eight downloads");
    let Kind::Server(server) = host.kind else { unreachable!() };
    let status = server.status();
    let (stopped, shutdown) = mpsc::channel();
    std::thread::spawn(move || {
        server.shutdown();
        let _ = stopped.send(());
    });
    shutdown.recv_timeout(WAIT).expect("the shutdown does not wait for the downloads");
    // Every session ended in order, those that waited for a download included: none was left behind
    // when the shutdown gave up waiting.
    let left = status.snapshot();
    assert_eq!((left.sessions, left.connected, left.federates), (0, 0, 0), "{left:?}");
}

/// What was read and not yet executed keeps its reader: while the engine is busy (here: locked by the
/// test), eight calls read and wait for it, and a ninth is not read, so the memory of the contents that
/// wait stays within eight calls. Once the engine executes them, the ninth is read.
#[test]
fn what_was_read_keeps_its_reader_until_it_is_executed() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    let host = Host::server(&setup, Rti::new(RtiConfig::default()));
    let Kind::Server(server) = &host.kind else { unreachable!() };
    let federates: Vec<Federate> = (0..=READING_CALLS).map(|_| host.federate()).collect();
    let (created, outcomes) = mpsc::channel();
    for (n, federate) in federates.iter().enumerate() {
        let (rti, url, created) =
            (federate.rti.clone(), web.url(&format!("/slow?held-{n}")), created.clone());
        std::thread::spawn(move || {
            let _ = created.send(rti.create_federation_execution(&unique(), &FomModule::url(&url)));
        });
    }
    for _ in 0..READING_CALLS {
        web.wait_for_slow();
    }
    let engine = server.engine();
    let busy = engine.lock().unwrap();
    for _ in 0..READING_CALLS {
        web.release();
    }
    common::wait_until("eight modules sent", || web.answered() == READING_CALLS);
    let slow = || web.requests().iter().filter(|target| target.starts_with("/slow?held")).count();
    assert!(
        holds_for(Duration::from_secs(1), || slow() == READING_CALLS),
        "a ninth call is read while eight wait for the engine: {:?}",
        web.requests()
    );
    drop(busy);
    web.wait_for_slow();
    web.release();
    for _ in 0..=READING_CALLS {
        outcomes.recv_timeout(WAIT).expect("every call ends").expect("its federation execution");
    }
}

/// A Create that names 100 000 URLs costs what its size costs: the URLs are deduplicated with a set and
/// cut to the first 64 (and the one after) before anything is done for each. Measured against a quarter
/// of them: a linear cost gives at most four times as long, a quadratic one sixteen; the bound is ten.
///
/// Load on the machine only makes a run slower, never faster than its cost. So the two sizes are measured
/// in turns, the order alternating, and each keeps its fastest run: a burst of load has to slow every run
/// of the larger size, spread over the whole test, to fail it, and the fastest runs come closer to the
/// costs as runs are added. When the bound is not met, the same number of turns is measured again and the
/// fastest runs of both series decide; a quadratic cost stays at sixteen however many runs there are.
#[test]
fn a_hundred_thousand_urls_cost_what_their_size_costs() {
    const TURNS: usize = 5;
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    let host = Host::server(&setup, Rti::new(RtiConfig::default()));
    let federate = host.federate();
    let modules = |count: usize| -> Vec<FomModule> {
        (0..count).map(|n| FomModule::url(format!("http://127.0.0.1:1/u{n}"))).collect()
    };
    let (quarter_modules, all_modules) = (modules(25_000), modules(100_000));
    let time = |modules: &[FomModule]| {
        let started = std::time::Instant::now();
        let error = federate.rti.create_federation_execution_with_modules(&unique(), modules).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM, "{error}");
        started.elapsed()
    };
    let (mut quarter, mut all) = (Duration::MAX, Duration::MAX);
    let mut measure = || {
        for turn in 0..TURNS {
            if turn % 2 == 0 {
                quarter = quarter.min(time(&quarter_modules));
                all = all.min(time(&all_modules));
            } else {
                all = all.min(time(&all_modules));
                quarter = quarter.min(time(&quarter_modules));
            }
        }
        all < quarter * 10
    };
    if !measure() {
        measure();
    }
    assert!(all < quarter * 10, "100 000 URLs took {all:?} at best, 25 000 took {quarter:?} at best");
}

/// A session terminated by its federate while its call executes or waits: the response always tells the
/// truth. Here the module is long to execute and the termination comes as soon as it is downloaded,
/// three times: a response that says the call was abandoned goes with a federation execution that does
/// not exist, a success with one that does.
#[test]
fn a_terminated_session_gets_the_true_response() {
    use microrti_fedpro::{ClientConfig, ClientSession, Endpoint};
    use microrti_proto::call_request::CallRequest as Request;
    use microrti_proto::call_response::CallResponse as Response;
    use microrti_proto::{CallRequest, ConnectRequest, CreateFederationExecutionRequest};

    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    let host = Host::server(&setup, Rti::new(RtiConfig::default()));
    let Kind::Server(server) = &host.kind else { unreachable!() };
    let port = server.local_addrs()[0].port();
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
    let observer = host.federate();
    let connect = || {
        let config = ClientConfig::new(Endpoint::tcp("127.0.0.1", port));
        let (session, _callbacks) = runtime.block_on(ClientSession::connect(config)).unwrap();
        let connect = CallRequest { call_request: Some(Request::ConnectRequest(ConnectRequest {})) };
        runtime.block_on(session.call(connect)).unwrap();
        session
    };
    let create = |name: &str, url: String| CallRequest {
        call_request: Some(Request::CreateFederationExecutionRequest(CreateFederationExecutionRequest {
            federation_name: name.to_owned(),
            fom_module: Some(microrti_proto::FomModule {
                fom_module: Some(microrti_proto::fom_module::FomModule::Url(url)),
            }),
        })),
    };
    // While the module is downloaded: the call is abandoned, answered so before the download ends, and
    // not executed.
    let session = connect();
    let pending = session.start_call(&create("Downloading", web.url("/slow?terminated")));
    web.wait_for_slow();
    runtime.block_on(session.terminate()).expect("terminated");
    let response = runtime.block_on(pending.wait()).expect("a response");
    let Some(Response::ExceptionData(exception)) = response.call_response else { panic!("{response:?}") };
    assert!(exception.details.contains("abandoned"), "{}", exception.details);
    web.release();
    observer.rti.join_federation_execution("observer", "Downloading").unwrap_err();
    for attempt in 0..3 {
        let name = format!("Terminated{attempt}");
        let answered = web.answered();
        let session = connect();
        let pending = session.start_call(&create(&name, web.url(&format!("/padded?{attempt}"))));
        common::wait_until("the module downloaded", || web.answered() > answered);
        runtime.block_on(session.terminate()).expect("terminated");
        let response = runtime.block_on(pending.wait()).expect("a response");
        // The federation execution exists if and only if the response says the call was executed.
        let exists = observer.rti.join_federation_execution("observer", &name).is_ok();
        if exists {
            observer.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        }
        match response.call_response {
            Some(Response::CreateFederationExecutionResponse(_)) => assert!(exists, "{attempt}: executed"),
            Some(Response::ExceptionData(exception)) => {
                assert!(exception.details.contains("abandoned"), "{attempt}: {}", exception.details);
                assert!(!exists, "{attempt}: answered as abandoned, yet executed");
            }
            other => panic!("{attempt}: {other:?}"),
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// nothing read by URL comes back to the federate

/// A file of the host of the RTI or the answer of a server of its network is quoted in no exception:
/// neither a header, nor a name in a certificate, nor a name or a value of a document; nor the
/// credentials of a URL.
#[test]
fn nothing_read_by_url_is_quoted() {
    let authority = Authority::new();
    let web = WebServer::start(None);
    let named_otherwise = authority.for_names(&["secret-name.invalid"]);
    let secure = WebServer::start(Some(&named_otherwise));
    // Names without the word the messages are searched for.
    let base = TempDir::new("hidden");
    let secret = base.path.join("hidden.xml");
    fs::write(&secret, "<secretConfig password=\"SECRET-PASS\"/>").unwrap();
    let secret_url = file_url(&secret);
    let credentials = format!("http://user:SECRET-PASS@{}/missing.xml", web.address);
    for host in Host::both(&Setup::trusting(&authority)) {
        let federate = host.federate();
        let rti = &federate.rti;
        for (url, kind) in [
            (secret_url.clone(), ExceptionKind::InvalidFOM),
            (web.url("/location"), ExceptionKind::CouldNotOpenFOM),
            (web.url("/tag"), ExceptionKind::ErrorReadingFOM),
            (secure.url("/Restaurant.xml"), ExceptionKind::CouldNotOpenFOM),
            (credentials.clone(), ExceptionKind::CouldNotOpenFOM),
        ] {
            let error = rti.create_federation_execution(&unique(), &FomModule::url(&url)).unwrap_err();
            assert_eq!(error.kind, kind, "{}: {url}: {error}", host.name());
            let message = error.message.to_lowercase();
            assert!(!message.contains("secret"), "{}: {url}: {error}", host.name());
        }
        let error = rti
            .create_federation_execution_with_mim(
                &unique(),
                &[FomModule::file(RESTAURANT)],
                &FomModule::url(&secret_url),
            )
            .unwrap_err();
        assert_eq!(error.kind, ExceptionKind::InvalidMIM);
        assert!(!error.message.to_lowercase().contains("secret"), "{error}");
        // The same document sent by content is the federate's own: its message is detailed.
        let error = rti.create_federation_execution(&unique(), &FomModule::file(&secret)).unwrap_err();
        assert!(error.message.contains("secretConfig"), "{error}");
    }
}

// ---------------------------------------------------------------------------------------------------
// fom_urls = "none"

#[test]
fn with_fom_urls_none_nothing_is_read() {
    let authority = Authority::new();
    let web = WebServer::start(None);
    let secure = WebServer::start(Some(&authority));
    let restaurant = fs::canonicalize(RESTAURANT).unwrap();
    let setup = Setup::trusting(&authority).with_urls(FomUrls::None);
    for host in Host::both(&setup) {
        let federate = host.federate();
        let rti = &federate.rti;
        for url in [
            file_url(&restaurant),
            text(&restaurant),
            "RestaurantFOMmodule-2025.xml".to_owned(),
            "file:///dev/zero".to_owned(),
            "ftp://127.0.0.1/Restaurant.xml".to_owned(),
            web.url("/Restaurant.xml"),
            secure.url("/Restaurant.xml"),
            String::new(),
        ] {
            let result = rti.create_federation_execution(&unique(), &FomModule::url(&url));
            assert_refused(host.name(), result, ExceptionKind::CouldNotOpenFOM, &url);
        }
        let mim = web.url("/Mim.xml");
        let result = rti.create_federation_execution_with_mim(
            &unique(),
            &[FomModule::file(RESTAURANT)],
            &FomModule::url(&mim),
        );
        assert_refused(host.name(), result, ExceptionKind::CouldNotOpenMIM, &mim);
        let lunch = unique();
        rti.create_federation_execution(&lunch, &FomModule::file(RESTAURANT)).unwrap();
        let guest = host.federate();
        let extension = secure.url("/Extension.xml");
        let result =
            guest.rti.join_federation_execution_with_modules("guest", &lunch, &[FomModule::url(&extension)]);
        assert_refused(host.name(), result.map(drop), ExceptionKind::CouldNotOpenFOM, &extension);
        // The same modules sent by content are not concerned.
        guest
            .rti
            .join_federation_execution_with_modules("guest", &lunch, &[FomModule::file(EXTENSION)])
            .unwrap();
        rti.create_federation_execution_with_mim(
            &unique(),
            &[FomModule::file(RESTAURANT)],
            &FomModule::file(MIM),
        )
        .unwrap();
    }
    assert!(web.requests().is_empty() && secure.requests().is_empty(), "nothing was downloaded");
}

// ---------------------------------------------------------------------------------------------------
// fom_url_directory

/// A file in three states, one after the other: a valid module, a module nobody may read, no file.
/// Returns what `attempt` gave in each.
fn in_three_states(file: &Path, content: &str, attempt: impl Fn() -> RtiResult<()>) -> [RtiResult<()>; 3] {
    copy(content, file);
    let readable = attempt();
    fs::set_permissions(file, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = attempt();
    fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
    fs::remove_file(file).unwrap();
    let missing = attempt();
    [readable, unreadable, missing]
}

/// The layout of the directory tests: `foms` is offered, `outside` is not.
struct Layout {
    base: TempDir,
    /// `foms` as the RTI is given it: under the temporary directory, through its symbolic links.
    given: PathBuf,
    /// `foms` with every symbolic link resolved.
    canonical: PathBuf,
}

impl Layout {
    fn new() -> Layout {
        let base = TempDir::new("directory");
        let given = base.path.join("foms");
        let outside = base.path.join("outside");
        let evil = base.path.join("foms-evil");
        for directory in [&given, &given.join("sub"), &outside, &evil] {
            fs::create_dir_all(directory).unwrap();
        }
        copy(RESTAURANT, &given.join("Restaurant.xml"));
        copy(RESTAURANT, &given.join("Restaurant module.xml"));
        copy(EXTENSION, &given.join("sub/Extension.xml"));
        copy(MIM, &given.join("Mim.xml"));
        // Valid modules outside: a refusal is the policy, not a broken module.
        copy(RESTAURANT, &outside.join("Restaurant.xml"));
        copy(MIM, &outside.join("Mim.xml"));
        copy(RESTAURANT, &evil.join("Restaurant.xml"));
        symlink("Restaurant.xml", given.join("inside-link.xml")).unwrap();
        symlink("../outside/Restaurant.xml", given.join("escape.xml")).unwrap();
        symlink("../outside/Mim.xml", given.join("escape-mim.xml")).unwrap();
        symlink("../outside/Secret.xml", given.join("escape-secret.xml")).unwrap();
        symlink("../outside", given.join("escape-dir")).unwrap();
        symlink("/", given.join("root")).unwrap();
        // Out to a sibling whose name begins like the directory's.
        symlink("../foms-evil/Restaurant.xml", given.join("evil-link.xml")).unwrap();
        symlink("../foms-evil", given.join("evil-dir")).unwrap();
        symlink("../foms/Restaurant.xml", outside.join("to-inside.xml")).unwrap();
        let canonical = fs::canonicalize(&given).unwrap();
        Layout { base, given, canonical }
    }

    fn setup(&self) -> Setup {
        Setup { urls: FomUrls::Directory(self.given.clone()), timeout: Duration::from_secs(30), roots: None }
    }
}

#[test]
fn with_fom_url_directory_only_its_files_are_read() {
    let layout = Layout::new();
    let web = WebServer::start(None);
    let (given, canonical, base) = (text(&layout.given), text(&layout.canonical), text(&layout.base.path));
    for host in Host::both(&layout.setup()) {
        let federate = host.federate();
        let rti = &federate.rti;
        let create = |url: &str| rti.create_federation_execution(&unique(), &FomModule::url(url));
        let context = host.name();

        // Inside: relative to the directory, absolute as given or resolved, percent escapes, a link that
        // stays inside.
        for url in [
            "file:Restaurant.xml".to_owned(),
            "file:./Restaurant.xml".to_owned(),
            "file:Restaurant%20module.xml".to_owned(),
            "file:inside-link.xml".to_owned(),
            "file:sub/Extension.xml".to_owned(),
            format!("file://{given}/Restaurant.xml"),
            format!("file://{canonical}/Restaurant.xml"),
            format!("file://{canonical}/Restaurant%20module.xml"),
            format!("file://localhost{given}/./Restaurant.xml"),
        ] {
            if url.ends_with("Extension.xml") {
                let modules = [FomModule::url("file:Restaurant.xml"), FomModule::url(&url)];
                rti.create_federation_execution_with_modules(&unique(), &modules)
                    .unwrap_or_else(|error| panic!("{context}: {url} is inside: {error}"));
            } else {
                create(&url).unwrap_or_else(|error| panic!("{context}: {url} is inside: {error}"));
            }
        }

        // Outside, written with `..`, or another scheme than file: refused, also where the path would
        // lead back inside.
        let refused = [
            "file:../outside/Restaurant.xml".to_owned(),
            "file:sub/../Restaurant.xml".to_owned(),
            "file:./sub/../../outside/Restaurant.xml".to_owned(),
            "file:%2E%2E/outside/Restaurant.xml".to_owned(),
            "file:sub%2F..%2FRestaurant.xml".to_owned(),
            format!("file://{canonical}/%2e%2e/outside/Restaurant.xml"),
            format!("file://{canonical}/../outside/Restaurant.xml"),
            format!("file://{base}/outside/Restaurant.xml"),
            format!("file://{base}/outside/to-inside.xml"),
            format!("file://{base}/foms-evil/Restaurant.xml"),
            format!("file://{base}/FOMS/Restaurant.xml"),
            format!("file://{base}/foms/../foms/Restaurant.xml"),
            "file:///etc/hosts".to_owned(),
            // Symbolic links inside that lead out.
            "file:escape.xml".to_owned(),
            "file:escape-dir/Restaurant.xml".to_owned(),
            "file:root/etc/hosts".to_owned(),
            "file:evil-link.xml".to_owned(),
            "file:evil-dir/Restaurant.xml".to_owned(),
            format!("file://{given}/escape.xml"),
            format!("file://{canonical}/evil-link.xml"),
            // Not in the directory at all.
            "file:Missing.xml".to_owned(),
            // http and https are not files of the directory.
            web.url("/Restaurant.xml"),
            "https://127.0.0.1:9/Restaurant.xml".to_owned(),
        ];
        for url in &refused {
            assert_refused(context, create(url), ExceptionKind::CouldNotOpenFOM, url);
            if url.starts_with("file:") && !url.starts_with("file://") {
                // The federate did not name the directory: the message does not either.
                let error = create(url).unwrap_err();
                assert!(!error.message.contains(&base) && !error.message.contains(&canonical), "{error}");
            }
        }
        // A path without a scheme is not a URL, as without a directory: not a refusal of the policy.
        for url in ["Restaurant.xml", given.as_str()] {
            assert_fails(context, create(url), ExceptionKind::CouldNotOpenFOM, url, NOT_A_URL);
        }
        // What is inside but not a regular file the RTI can open is refused alike: an absolute path to
        // the directory or a subdirectory, or to a file that cannot be read, would confirm a guessed path.
        let locked = layout.given.join("Locked.xml");
        copy(RESTAURANT, &locked);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let mut not_offered = vec![
            "file:sub".to_owned(),
            "file:.".to_owned(),
            "file:sub/".to_owned(),
            format!("file://{given}"),
            format!("file://{given}/"),
            format!("file://{canonical}/sub"),
            format!("file://{canonical}/sub/"),
        ];
        if fs::read(&locked).is_err() {
            not_offered.extend(["file:Locked.xml".to_owned(), format!("file://{canonical}/Locked.xml")]);
        } else {
            eprintln!("skipped the unreadable file: this user reads a file without read permission (root)");
        }
        for url in &not_offered {
            assert_refused(context, create(url), ExceptionKind::CouldNotOpenFOM, url);
        }
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
        create("file:Locked.xml").expect("the same file, readable");
        fs::remove_file(&locked).unwrap();
        // A file outside, through a link, answers alike whether it exists, cannot be read or is missing.
        let secret = layout.base.path.join("outside/Secret.xml");
        for url in ["file:escape-secret.xml", "file:../outside/Secret.xml"] {
            for result in in_three_states(&secret, RESTAURANT, || create(url)) {
                assert_refused(context, result, ExceptionKind::CouldNotOpenFOM, url);
            }
        }
    }
    assert!(web.requests().is_empty(), "nothing was downloaded: {:?}", web.requests());
}

#[test]
fn with_fom_url_directory_the_mim_and_the_modules_of_a_join_follow_the_same_rule() {
    let layout = Layout::new();
    for host in Host::both(&layout.setup()) {
        let context = host.name();
        let creator = host.federate();
        let restaurant = [FomModule::url("file:Restaurant.xml")];
        let lunch = unique();
        creator
            .rti
            .create_federation_execution_with_mim(&lunch, &restaurant, &FomModule::url("file:Mim.xml"))
            .unwrap();
        for url in ["file:../outside/Mim.xml", "file:escape-mim.xml", "file:Missing.xml"] {
            let result = creator.rti.create_federation_execution_with_mim(
                &unique(),
                &restaurant,
                &FomModule::url(url),
            );
            assert_refused(context, result, ExceptionKind::CouldNotOpenMIM, url);
        }
        let guest = host.federate();
        for url in ["file:escape.xml", "file:../outside/Restaurant.xml"] {
            let result =
                guest.rti.join_federation_execution_with_modules("guest", &lunch, &[FomModule::url(url)]);
            assert_refused(context, result.map(drop), ExceptionKind::CouldNotOpenFOM, url);
        }
        let extension = [FomModule::url("file:sub/Extension.xml")];
        guest.rti.join_federation_execution_with_modules("guest", &lunch, &extension).unwrap();
        // The extension was merged: its class is known.
        guest.rti.get_object_class_handle("HLAobjectRoot.Food.Drink.Soda").unwrap();
    }
}

// ---------------------------------------------------------------------------------------------------
// the order of the exceptions

/// Authorizes Create and Join for the federation executions whose name begins with `Open`.
struct OpenOnly;

impl microrti_engine::auth::Authorizer for OpenOnly {
    fn name(&self) -> &str {
        "OpenOnly"
    }

    fn authorize_rti_operation(
        &self,
        _: &microrti_proto::Credentials,
    ) -> microrti_engine::auth::AuthorizationResult {
        microrti_engine::auth::AuthorizationResult::authorized()
    }

    fn authorize_federation_operation(
        &self,
        _: &microrti_proto::Credentials,
        name: &str,
    ) -> microrti_engine::auth::AuthorizationResult {
        if name.starts_with("Open") {
            microrti_engine::auth::AuthorizationResult::authorized()
        } else {
            microrti_engine::auth::AuthorizationResult::unauthorized("not this one")
        }
    }

    fn authorize_federate_operation(
        &self,
        credentials: &microrti_proto::Credentials,
        federation: &str,
        _: Option<&str>,
        _: &str,
    ) -> microrti_engine::auth::AuthorizationResult {
        self.authorize_federation_operation(credentials, federation)
    }
}

/// The exceptions keep the order of 4.5.5 and 4.11.5 with modules named by URL, and nothing is read for a
/// service that raises an exception before its modules: the web server counts what was asked of it.
#[test]
fn the_exceptions_keep_their_order_and_nothing_is_read_before_the_modules() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(30), roots: None };
    let engine = || Rti::with_authorizer(RtiConfig::default(), Box::new(OpenOnly));
    let base = TempDir::new("order");
    let directory = file_url(&base.path);
    let invalid = || FomModule::content("Invalid.xml", "<notAnObjectModel/>");
    use ExceptionKind as E;
    for host in Host::both_with(&setup, engine) {
        let context = host.name();
        let federate = host.federate();
        let rti = &federate.rti;
        let count = |target: &str| web.requests().iter().filter(|asked| *asked == target).count();
        let gone = web.url("/gone.xml");
        let good = web.url("/Restaurant.xml");

        // Before the modules: nothing is asked of the web server.
        let before = count("/gone.xml");
        let error = rti.create_federation_execution("Closed", &FomModule::url(&gone)).unwrap_err();
        assert_eq!(error.kind, E::Unauthorized, "{context}: {error}");
        let open = format!("Open{}", unique());
        rti.create_federation_execution(&open, &FomModule::file(RESTAURANT)).unwrap();
        let error = rti.create_federation_execution(&open, &FomModule::url(&gone)).unwrap_err();
        assert_eq!(error.kind, E::FederationExecutionAlreadyExists, "{context}: {error}");
        let error = rti
            .create_federation_execution_with_mim(&open, &[FomModule::url(&gone)], &FomModule::url(&gone))
            .unwrap_err();
        assert_eq!(error.kind, E::FederationExecutionAlreadyExists, "{context}: {error}");
        rti.join_federation_execution_with_name("A", "test", &open).unwrap();
        let error =
            rti.join_federation_execution_with_modules("test", &open, &[FomModule::url(&gone)]).unwrap_err();
        assert_eq!(error.kind, E::FederateAlreadyExecutionMember, "{context}: {error}");
        let guest = host.federate();
        let error =
            guest.rti.join_federation_execution_with_modules("test", "Closed", &[FomModule::url(&gone)]);
        assert_eq!(error.unwrap_err().kind, E::Unauthorized, "{context}");
        rti.request_federation_save("S").unwrap();
        let error = guest.rti.join_federation_execution_with_modules("test", &open, &[FomModule::url(&gone)]);
        assert_eq!(error.unwrap_err().kind, E::SaveInProgress, "{context}");
        assert_eq!(count("/gone.xml"), before, "{context}: nothing read before the modules");
        // The same requests where they go as far as their modules: read, and raised.
        let fresh = format!("Open{}", unique());
        let result = rti.create_federation_execution(&fresh, &FomModule::url(&gone));
        assert_fails(context, result, E::CouldNotOpenFOM, &gone, "HTTP status 404");
        assert_eq!(count("/gone.xml"), before + 1, "{context}");

        // Among the modules: could not open, then error reading, then invalid, over all of them; the MIM
        // before the FOM modules.
        let result = rti.create_federation_execution_with_modules(
            &fresh,
            &[invalid(), FomModule::url(&directory), FomModule::url(&gone)],
        );
        assert_fails(context, result, E::CouldNotOpenFOM, &gone, "HTTP status 404");
        let result =
            rti.create_federation_execution_with_modules(&fresh, &[invalid(), FomModule::url(&directory)]);
        assert_fails(context, result, E::ErrorReadingFOM, &directory, "not a regular file");
        let result =
            rti.create_federation_execution_with_modules(&fresh, &[FomModule::url(&good), invalid()]);
        assert_eq!(result.unwrap_err().kind, E::InvalidFOM, "{context}");
        let result = rti.create_federation_execution_with_mim(
            &fresh,
            &[FomModule::url(&gone)],
            &FomModule::url(&directory),
        );
        assert_fails(context, result, E::ErrorReadingMIM, &directory, "not a regular file");

        // Join: the modules before whether the federation execution exists (4.11.5).
        let other = host.federate();
        let result =
            other.rti.join_federation_execution_with_modules("test", "OpenNowhere", &[FomModule::url(&gone)]);
        assert_fails(context, result.map(drop), E::CouldNotOpenFOM, &gone, "HTTP status 404");
        let result =
            other.rti.join_federation_execution_with_modules("test", "OpenNowhere", &[FomModule::url(&good)]);
        assert_eq!(result.unwrap_err().kind, E::FederationExecutionDoesNotExist, "{context}");
    }
}

// ---------------------------------------------------------------------------------------------------
// a slow download

/// While the RTI waits for the module of one federate, it serves another: the positive witness is the
/// answer the other federate gets before the download ends. Then the download ends and the first
/// federate gets its federation execution.
#[test]
fn a_slow_download_holds_only_the_federate_that_asked_for_it() {
    let web = WebServer::start(None);
    let setup = Setup { urls: FomUrls::All, timeout: Duration::from_secs(60), roots: None };
    for host in Host::both(&setup) {
        let context = host.name();
        let slow = host.federate();
        let other = host.federate();
        let name = unique();
        let (created, outcome) = mpsc::channel();
        let (rti, url, federation) = (slow.rti.clone(), web.url("/slow"), name.clone());
        std::thread::spawn(move || {
            let _ = created.send(rti.create_federation_execution(&federation, &FomModule::url(&url)));
        });
        web.wait_for_slow();
        // The download is under way: another federate is served meanwhile.
        let (served, answer) = mpsc::channel();
        let rti = other.rti.clone();
        std::thread::spawn(move || {
            let _ = served.send(rti.create_federation_execution(&unique(), &FomModule::file(RESTAURANT)));
        });
        let served = answer.recv_timeout(WAIT);
        web.release();
        served
            .unwrap_or_else(|_| panic!("{context}: the other federate waits for the download"))
            .expect("the other federation execution");
        outcome.recv_timeout(WAIT).expect("the slow call ends").expect("the slow federation execution");
        other.rti.join_federation_execution("test", &name).expect("it exists");
    }
}

// ---------------------------------------------------------------------------------------------------
// the policy in the library

/// The server reads what its settings say, also with an engine the application built; the embedded RTI
/// changes its policy for the calls that follow.
#[test]
fn the_policy_follows_the_settings_of_each_rti() {
    let layout = Layout::new();
    let outside = file_url(&layout.base.path.join("outside/Restaurant.xml"));
    for (urls, read) in [
        // A relative file: URL has a meaning only with a directory.
        (FomUrls::All, [true, false]),
        (FomUrls::None, [false, false]),
        (FomUrls::Directory(layout.given.clone()), [false, true]),
    ] {
        let setup = Setup { urls: urls.clone(), timeout: Duration::from_secs(30), roots: None };
        let host = Host::server(&setup, Rti::new(RtiConfig::default()));
        let federate = host.federate();
        for (url, expected) in [outside.as_str(), "file:Restaurant.xml"].into_iter().zip(read) {
            let result = federate.rti.create_federation_execution(&unique(), &FomModule::url(url));
            assert_eq!(result.is_ok(), expected, "{urls:?}: {url}: {result:?}");
        }
    }

    let embedded = EmbeddedRti::new(RtiConfig::default());
    assert!(embedded.fom_url_reader().policy().is_unrestricted(), "the default of the embedded RTI");
    let federate = Connect::to("embedded:").connect_with(embedded.ambassador()).unwrap();
    let create = |url: &str| federate.rti.create_federation_execution(&unique(), &FomModule::url(url));
    create(&outside).expect("read by default");
    embedded.set_fom_url_policy(FomUrlPolicy::refused());
    assert_refused("embedded", create(&outside), ExceptionKind::CouldNotOpenFOM, &outside);
    embedded.set_fom_url_policy(FomUrlPolicy::directory(&layout.given).unwrap());
    assert_refused("embedded", create(&outside), ExceptionKind::CouldNotOpenFOM, &outside);
    create("file:Restaurant.xml").expect("a file of the directory");
    let timeout = embedded.fom_url_reader().timeout();
    assert_eq!(timeout, microrti::FomUrlReader::DEFAULT_TIMEOUT, "the policy alone changed");
    embedded.set_fom_url_reader(microrti::FomUrlReader::default());
    create(&outside).expect("read again");
}
