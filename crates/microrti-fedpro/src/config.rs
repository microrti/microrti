//! Configuration of both roles: endpoints, TLS material, and the timeouts of Tables 31 and 32.

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use microrti_core::{DEFAULT_PORT_TCP, DEFAULT_PORT_TLS, DEFAULT_PORT_WS, DEFAULT_PORT_WSS};

use crate::error::FedProError;
use crate::frame::DEFAULT_MAX_MESSAGE_SIZE;
use crate::history::DEFAULT_HISTORY_LIMIT;
use crate::server::SessionId;

/// Default of `RTI_TIMEOUT_HEART` (Table 31): silence after which the RTI declares a session inactive.
pub const RTI_TIMEOUT_HEART: Duration = Duration::from_secs(180);
/// Default of `RTI_TIMEOUT_PURGE` (Table 31): inactivity after which the RTI purges a session.
pub const RTI_TIMEOUT_PURGE: Duration = Duration::from_secs(600);
/// Default of `FED_INT_HEART` (Table 32): idle time after which the federate sends a heartbeat.
pub const FED_INT_HEART: Duration = Duration::from_secs(60);
/// Default of `FED_TIMEOUT_HEART` (Table 32): RTI silence after which the federate considers it unreachable.
pub const FED_TIMEOUT_HEART: Duration = Duration::from_secs(180);
/// Default of `FED_TIMEOUT_RECONNECT` (Table 32): time after which the federate stops trying to reconnect.
pub const FED_TIMEOUT_RECONNECT: Duration = Duration::from_secs(600);

/// The four transports of 12.13.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TransportKind {
    /// Plain TCP (default port 15164).
    Tcp,
    /// TLS 1.3 over TCP (default port 15165).
    Tls,
    /// WebSocket over TCP (default port 80).
    WebSocket,
    /// WebSocket over TLS 1.3 (default port 443).
    WebSocketSecure,
}

impl TransportKind {
    /// The default port of 12.13.5.
    pub const fn default_port(self) -> u16 {
        match self {
            TransportKind::Tcp => DEFAULT_PORT_TCP,
            TransportKind::Tls => DEFAULT_PORT_TLS,
            TransportKind::WebSocket => DEFAULT_PORT_WS,
            TransportKind::WebSocketSecure => DEFAULT_PORT_WSS,
        }
    }

    /// The scheme of the textual endpoint form: `tcp`, `tls`, `ws` or `wss`.
    pub const fn scheme(self) -> &'static str {
        match self {
            TransportKind::Tcp => "tcp",
            TransportKind::Tls => "tls",
            TransportKind::WebSocket => "ws",
            TransportKind::WebSocketSecure => "wss",
        }
    }

    /// `true` for the two transports that run over TLS.
    pub const fn is_secure(self) -> bool {
        matches!(self, TransportKind::Tls | TransportKind::WebSocketSecure)
    }

    /// `true` for the two WebSocket transports.
    pub const fn is_websocket(self) -> bool {
        matches!(self, TransportKind::WebSocket | TransportKind::WebSocketSecure)
    }
}

impl fmt::Display for TransportKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.scheme())
    }
}

/// Certificates a federate trusts when it validates the RTI certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustAnchors {
    /// A PEM file holding one or more certificates; read at every connection attempt.
    PemFile(PathBuf),
    /// PEM text held in memory, one or more certificates.
    Pem(Vec<u8>),
}

/// TLS behaviour of the federate side (12.13.5.1).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TlsMode {
    /// Encryption only: the certificate presented by the RTI is not validated.
    #[default]
    EncryptionOnly,
    /// The RTI certificate must chain to one of these trust anchors and match the server name.
    ServerAuth(TrustAnchors),
}

/// Where and how a federate reaches the RTI.
///
/// The textual form parsed by [`Endpoint::from_str`] is `tcp://host[:port]`, `tls://host[:port]`,
/// `ws://host[:port][/path]` or `wss://host[:port][/path]`; a bare `host[:port]` means TCP. IPv6 addresses
/// are written in brackets when a port follows (`tcp://[::1]:15164`). A missing port is the default port
/// of the transport. TLS settings are not part of the text: a parsed `tls://` or `wss://` endpoint uses
/// [`TlsMode::EncryptionOnly`] until [`Endpoint::with_tls`] supplies trust anchors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Transport to use.
    pub kind: TransportKind,
    /// DNS name or IP address of the RTI.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Request path (and query) of the WebSocket handshake; ignored by the other transports.
    pub path: String,
    /// TLS behaviour; ignored by the transports without TLS.
    pub tls: TlsMode,
    /// Name the RTI certificate must match and that is sent as SNI; the host when `None`.
    pub server_name: Option<String>,
}

impl Endpoint {
    /// An endpoint of the given transport with default path and TLS settings.
    pub fn new(kind: TransportKind, host: impl Into<String>, port: u16) -> Endpoint {
        Endpoint {
            kind,
            host: host.into(),
            port,
            path: "/".to_owned(),
            tls: TlsMode::default(),
            server_name: None,
        }
    }

    /// A plain TCP endpoint.
    pub fn tcp(host: impl Into<String>, port: u16) -> Endpoint {
        Endpoint::new(TransportKind::Tcp, host, port)
    }

    /// A TLS endpoint.
    pub fn tls(host: impl Into<String>, port: u16, tls: TlsMode) -> Endpoint {
        Endpoint::new(TransportKind::Tls, host, port).with_tls(tls)
    }

    /// A WebSocket endpoint with request path `/`.
    pub fn ws(host: impl Into<String>, port: u16) -> Endpoint {
        Endpoint::new(TransportKind::WebSocket, host, port)
    }

    /// A secure WebSocket endpoint with request path `/`.
    pub fn wss(host: impl Into<String>, port: u16, tls: TlsMode) -> Endpoint {
        Endpoint::new(TransportKind::WebSocketSecure, host, port).with_tls(tls)
    }

    /// Replaces the TLS behaviour.
    #[must_use]
    pub fn with_tls(mut self, tls: TlsMode) -> Endpoint {
        self.tls = tls;
        self
    }

    /// Replaces the WebSocket request path (a leading `/` is added when missing).
    #[must_use]
    pub fn with_path(mut self, path: impl Into<String>) -> Endpoint {
        let path = path.into();
        self.path = if path.starts_with('/') { path } else { format!("/{path}") };
        self
    }

    /// Sets the name the RTI certificate must match (and the SNI value) when it differs from the host.
    #[must_use]
    pub fn with_server_name(mut self, server_name: impl Into<String>) -> Endpoint {
        self.server_name = Some(server_name.into());
        self
    }

    /// `host:port`, with brackets around an IPv6 address.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    fn invalid(input: &str, detail: impl Into<String>) -> FedProError {
        FedProError::InvalidEndpoint { input: input.to_owned(), detail: detail.into() }
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://{}", self.kind.scheme(), self.authority())?;
        if self.kind.is_websocket() {
            f.write_str(&self.path)?;
        }
        Ok(())
    }
}

/// Splits `host[:port]`, `[v6]` or `[v6]:port`; a bare IPv6 address without brackets has no port.
fn split_host_port(authority: &str) -> Result<(&str, Option<&str>), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some((host, after)) = rest.split_once(']') else {
            return Err("missing `]` after the IPv6 address".to_owned());
        };
        return match after.strip_prefix(':') {
            Some(port) => Ok((host, Some(port))),
            None if after.is_empty() => Ok((host, None)),
            None => Err(format!("unexpected text `{after}` after the IPv6 address")),
        };
    }
    if authority.matches(':').count() > 1 {
        return Ok((authority, None));
    }
    match authority.split_once(':') {
        Some((host, port)) => Ok((host, Some(port))),
        None => Ok((authority, None)),
    }
}

impl FromStr for Endpoint {
    type Err = FedProError;

    fn from_str(input: &str) -> Result<Endpoint, FedProError> {
        let text = input.trim();
        let (kind, rest) = match text.split_once("://") {
            Some((scheme, rest)) => {
                let kind = match scheme.to_ascii_lowercase().as_str() {
                    "tcp" => TransportKind::Tcp,
                    "tls" => TransportKind::Tls,
                    "ws" => TransportKind::WebSocket,
                    "wss" => TransportKind::WebSocketSecure,
                    other => {
                        return Err(Endpoint::invalid(
                            input,
                            format!("unknown scheme `{other}` (expected tcp, tls, ws or wss)"),
                        ));
                    }
                };
                (kind, rest)
            }
            None => (TransportKind::Tcp, text),
        };
        let split = rest.find(['/', '?']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(split);
        let path = if kind.is_websocket() {
            if path.starts_with('/') { path.to_owned() } else { format!("/{path}") }
        } else if path.is_empty() || path == "/" {
            "/".to_owned()
        } else {
            return Err(Endpoint::invalid(input, format!("a {kind} endpoint has no path")));
        };
        let (host, port) = split_host_port(authority).map_err(|detail| Endpoint::invalid(input, detail))?;
        if host.is_empty() {
            return Err(Endpoint::invalid(input, "the host is missing"));
        }
        if host.contains(|character: char| character.is_whitespace() || character == '@') {
            return Err(Endpoint::invalid(input, format!("`{host}` is not a host name or address")));
        }
        let port = match port {
            None => kind.default_port(),
            Some(port) => match port.parse::<u16>() {
                Ok(port) if port != 0 => port,
                _ => return Err(Endpoint::invalid(input, format!("`{port}` is not a port number"))),
            },
        };
        Ok(Endpoint { kind, host: host.to_owned(), port, path, tls: TlsMode::default(), server_name: None })
    }
}

/// Settings of the federate side of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// Where the RTI listens.
    pub endpoint: Endpoint,
    /// `FED_INT_HEART`: a heartbeat is sent when nothing was sent for this long (default 60 s).
    pub fed_int_heart: Duration,
    /// `FED_TIMEOUT_HEART`: when nothing was received for this long the RTI is considered unreachable and
    /// the federate reconnects (default 180 s). Also bounds the wait for `CTRL_RESUME_STATUS`.
    pub fed_timeout_heart: Duration,
    /// `FED_TIMEOUT_RECONNECT`: the federate gives the session up when it could not be resumed within this
    /// time after the connection fault (default 600 s).
    pub fed_timeout_reconnect: Duration,
    /// Bound on one transport connection attempt, handshakes included (default 10 s).
    pub connect_timeout: Duration,
    /// Bound on each wait for `CTRL_NEW_SESSION_STATUS` (default 10 s).
    pub new_session_timeout: Duration,
    /// How many times the session start-up may be attempted (connection attempts after a broken
    /// connection and repeated new-session requests after a wait timeout; default 3).
    pub startup_attempts: u32,
    /// Pause between two reconnection attempts (default 1 s).
    pub reconnect_interval: Duration,
    /// Bound on the wait for `CTRL_SESSION_TERMINATED` (default 10 s).
    pub terminate_timeout: Duration,
    /// Bound of the message history buffer, in messages (default 2000).
    pub history_limit: usize,
    /// Largest message accepted from the RTI, header included (default 64 MiB). A larger
    /// `HLA_CALL_RESPONSE` fails its call with [`FedProError::MessageTooLarge`] and the session goes on;
    /// a larger `HLA_CALLBACK_REQUEST` ends the session with that error, except during the termination,
    /// when callbacks are no longer delivered. Over WebSocket, a message more
    /// than 1 MiB above the limit ends the session as a bad message ([`FedProError::Protocol`]).
    pub max_message_size: usize,
}

impl ClientConfig {
    /// The default settings for `endpoint`.
    pub fn new(endpoint: Endpoint) -> ClientConfig {
        ClientConfig {
            endpoint,
            fed_int_heart: FED_INT_HEART,
            fed_timeout_heart: FED_TIMEOUT_HEART,
            fed_timeout_reconnect: FED_TIMEOUT_RECONNECT,
            connect_timeout: Duration::from_secs(10),
            new_session_timeout: Duration::from_secs(10),
            startup_attempts: 3,
            reconnect_interval: Duration::from_secs(1),
            terminate_timeout: Duration::from_secs(10),
            history_limit: DEFAULT_HISTORY_LIMIT,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
        }
    }

    /// Checks that the settings can be used.
    pub fn validate(&self) -> Result<(), FedProError> {
        let durations = [
            ("FED_INT_HEART", self.fed_int_heart),
            ("FED_TIMEOUT_HEART", self.fed_timeout_heart),
            ("connect_timeout", self.connect_timeout),
            ("new_session_timeout", self.new_session_timeout),
            ("terminate_timeout", self.terminate_timeout),
        ];
        for (name, value) in durations {
            if value.is_zero() {
                return Err(FedProError::Config(format!("{name} must not be zero")));
            }
        }
        if self.startup_attempts == 0 {
            return Err(FedProError::Config("startup_attempts must be at least 1".to_owned()));
        }
        if self.endpoint.host.is_empty() {
            return Err(FedProError::Config("the endpoint has no host".to_owned()));
        }
        Ok(())
    }
}

/// Certificate chain and private key of the RTI, both as PEM text.
#[derive(Clone, PartialEq, Eq)]
pub struct ServerTls {
    /// The certificate chain, leaf certificate first.
    pub certificate_chain_pem: Vec<u8>,
    /// The private key (PKCS#8, PKCS#1 or SEC1, unencrypted), possibly after other PEM blocks such as
    /// `EC PARAMETERS`.
    pub private_key_pem: Vec<u8>,
}

impl ServerTls {
    /// TLS material held in memory.
    pub fn from_pem(
        certificate_chain_pem: impl Into<Vec<u8>>,
        private_key_pem: impl Into<Vec<u8>>,
    ) -> ServerTls {
        ServerTls {
            certificate_chain_pem: certificate_chain_pem.into(),
            private_key_pem: private_key_pem.into(),
        }
    }

    /// Checks that a TLS listener can use this material: certificates and key are readable PEM, the key
    /// is unencrypted and of a kind TLS 1.3 accepts, the leaf certificate is usable and matches the key.
    /// The message of the [`FedProError::Config`] tells what is wrong, and how to make usable material
    /// when OpenSSL or LibreSSL wrote it that way by default; it starts with `private key:` when the key
    /// alone is at fault.
    pub fn check(&self) -> Result<(), FedProError> {
        crate::transport::server_tls(self).map(|_| ())
    }

    /// `true` when the private key is encrypted (which [`ServerTls::check`] refuses).
    pub fn private_key_is_encrypted(&self) -> bool {
        crate::transport::is_encrypted_private_key(&self.private_key_pem)
    }

    /// Reads the certificate chain and the private key from two PEM files.
    pub fn from_pem_files(certificate_chain: &Path, private_key: &Path) -> Result<ServerTls, FedProError> {
        let read = |path: &Path| {
            std::fs::read(path)
                .map_err(|error| FedProError::Config(format!("cannot read {}: {error}", path.display())))
        };
        Ok(ServerTls { certificate_chain_pem: read(certificate_chain)?, private_key_pem: read(private_key)? })
    }
}

impl fmt::Debug for ServerTls {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerTls")
            .field("certificate_chain_pem", &format_args!("{} bytes", self.certificate_chain_pem.len()))
            .field("private_key_pem", &"<redacted>")
            .finish()
    }
}

/// One listening address of the RTI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenerConfig {
    /// Transport spoken on this address.
    pub kind: TransportKind,
    /// Address to bind; port 0 lets the system choose (see `Server::local_addrs`).
    pub addr: SocketAddr,
    /// Certificate and key; required by the TLS and secure WebSocket transports.
    pub tls: Option<ServerTls>,
    /// The WebSocket transports: the browser origins allowed to connect, each as a browser sends it in
    /// the `Origin` header (`scheme://host[:port]`), compared exactly. A WebSocket handshake whose
    /// `Origin` is not in the list is refused with `403 Forbidden`, so that a web page the user happens to
    /// open cannot reach the RTI through the browser; a handshake without `Origin`, from a program that is
    /// not a browser, is accepted. Empty by default: no browser page may connect. The TCP and TLS
    /// transports ignore the list.
    pub allowed_origins: Vec<String>,
}

impl ListenerConfig {
    /// A plain TCP listener.
    pub fn tcp(addr: SocketAddr) -> ListenerConfig {
        ListenerConfig { kind: TransportKind::Tcp, addr, tls: None, allowed_origins: Vec::new() }
    }

    /// A TLS listener.
    pub fn tls(addr: SocketAddr, tls: ServerTls) -> ListenerConfig {
        ListenerConfig { kind: TransportKind::Tls, addr, tls: Some(tls), allowed_origins: Vec::new() }
    }

    /// A WebSocket listener; no browser origin is allowed (see [`ListenerConfig::with_allowed_origins`]).
    pub fn ws(addr: SocketAddr) -> ListenerConfig {
        ListenerConfig { kind: TransportKind::WebSocket, addr, tls: None, allowed_origins: Vec::new() }
    }

    /// A secure WebSocket listener; no browser origin is allowed (see
    /// [`ListenerConfig::with_allowed_origins`]).
    pub fn wss(addr: SocketAddr, tls: ServerTls) -> ListenerConfig {
        ListenerConfig {
            kind: TransportKind::WebSocketSecure,
            addr,
            tls: Some(tls),
            allowed_origins: Vec::new(),
        }
    }

    /// The listener with these browser origins allowed (see [`ListenerConfig::allowed_origins`]).
    pub fn with_allowed_origins<I, S>(mut self, origins: I) -> ListenerConfig
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.allowed_origins = origins.into_iter().map(Into::into).collect();
        self
    }
}

/// Default of [`ServerConfig::tls_handshakes_per_address`]: many more federates than connect at the same
/// moment from one address, and half of the 1024 descriptors a process often has.
pub const DEFAULT_TLS_HANDSHAKES_PER_ADDRESS: usize = 512;

/// Settings of the RTI side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerConfig {
    /// The addresses to listen on; any number, any mix of transports.
    pub listeners: Vec<ListenerConfig>,
    /// `RTI_TIMEOUT_HEART`: a session whose federate was silent for this long becomes inactive; its
    /// connection is closed and the federate may resume later (default 180 s).
    pub rti_timeout_heart: Duration,
    /// `RTI_TIMEOUT_PURGE`: a session that stayed inactive for this long is purged (default 600 s).
    pub rti_timeout_purge: Duration,
    /// Bound on the transport handshakes and on the wait for the first message of a new connection
    /// (default 10 s).
    pub handshake_timeout: Duration,
    /// Connections of the TLS and secure WebSocket listeners, all together, that one address may have
    /// before their first message, handshakes included (default
    /// [`DEFAULT_TLS_HANDSHAKES_PER_ADDRESS`]). One more is served at once, and the oldest of that address
    /// is dropped. An IPv6 network of 64 bits counts as one address. Federates behind one address
    /// translation, or a proxy, share the number: keep it above the federates that may connect at the same
    /// moment.
    pub tls_handshakes_per_address: usize,
    /// Number of sessions that may exist at the same time; further `CTRL_NEW_SESSION` requests are
    /// answered "out of resources" (default 4096).
    pub max_sessions: usize,
    /// Bound of the message history buffer of each session, in messages (default 2000).
    pub history_limit: usize,
    /// Largest message accepted from a federate, header included (default 64 MiB). A larger
    /// `HLA_CALL_REQUEST` is answered with `RTIinternalError` without reaching the service, and the
    /// session goes on. Over WebSocket, a message more than 1 MiB above the limit ends the session as a
    /// bad message (`LossCause::BadMessage`): it cannot be resumed.
    pub max_message_size: usize,
    /// How long a connection that is being closed in an orderly way may take to deliver its last
    /// messages (default 2 s).
    pub close_linger: Duration,
    /// Accept a `CTRL_RESUME_REQUEST` whose header has no valid sequence number (default `true`).
    ///
    /// A literal reading of 12.13.4.6 a) 8) makes such a request a bad message, but a widely used
    /// open-source federate library sends exactly that, and the number has no use on a new connection.
    pub lenient_resume_sequence_number: bool,
    /// How the log of the server names a session (default: its session identifier).
    pub session_labels: SessionLabels,
}

/// How the log of the server names a session. The session identifier is enough to resume a session
/// (12.13.4.6); a server that shows its log to others may name sessions by an id of its own instead.
/// Presentation only: two settings that differ only here compare equal.
#[derive(Clone, Default)]
pub struct SessionLabels(Option<std::sync::Arc<dyn Fn(SessionId) -> String + Send + Sync>>);

impl SessionLabels {
    /// Names each session by what `label` gives for it.
    pub fn new(label: impl Fn(SessionId) -> String + Send + Sync + 'static) -> SessionLabels {
        SessionLabels(Some(std::sync::Arc::new(label)))
    }

    /// The name of a session in the log.
    pub fn label(&self, session: SessionId) -> String {
        match &self.0 {
            Some(label) => label(session),
            None => session.to_string(),
        }
    }
}

impl fmt::Debug for SessionLabels {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_some() { "SessionLabels(custom)" } else { "SessionLabels(identifier)" })
    }
}

impl PartialEq for SessionLabels {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for SessionLabels {}

impl ServerConfig {
    /// The default settings with the given listeners.
    pub fn new(listeners: Vec<ListenerConfig>) -> ServerConfig {
        ServerConfig {
            listeners,
            rti_timeout_heart: RTI_TIMEOUT_HEART,
            rti_timeout_purge: RTI_TIMEOUT_PURGE,
            handshake_timeout: Duration::from_secs(10),
            tls_handshakes_per_address: DEFAULT_TLS_HANDSHAKES_PER_ADDRESS,
            max_sessions: 4096,
            history_limit: DEFAULT_HISTORY_LIMIT,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
            close_linger: Duration::from_secs(2),
            lenient_resume_sequence_number: true,
            session_labels: SessionLabels::default(),
        }
    }

    /// Checks that the settings can be used.
    pub fn validate(&self) -> Result<(), FedProError> {
        if self.listeners.is_empty() {
            return Err(FedProError::Config("no listener is configured".to_owned()));
        }
        for listener in &self.listeners {
            if listener.kind.is_secure() && listener.tls.is_none() {
                return Err(FedProError::Config(format!(
                    "the {} listener on {} needs a certificate and a private key",
                    listener.kind, listener.addr
                )));
            }
        }
        let durations = [
            ("RTI_TIMEOUT_HEART", self.rti_timeout_heart),
            ("RTI_TIMEOUT_PURGE", self.rti_timeout_purge),
            ("handshake_timeout", self.handshake_timeout),
        ];
        for (name, value) in durations {
            if value.is_zero() {
                return Err(FedProError::Config(format!("{name} must not be zero")));
            }
        }
        if self.tls_handshakes_per_address == 0 {
            return Err(FedProError::Config("tls_handshakes_per_address must not be zero".to_owned()));
        }
        Ok(())
    }
}

impl Default for ServerConfig {
    /// The default settings without any listener.
    fn default() -> Self {
        ServerConfig::new(Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Endpoint {
        text.parse().unwrap_or_else(|error| panic!("{text}: {error}"))
    }

    #[test]
    fn standard_defaults() {
        let client = ClientConfig::new(Endpoint::tcp("rti", 15164));
        assert_eq!(client.fed_int_heart, Duration::from_secs(60));
        assert_eq!(client.fed_timeout_heart, Duration::from_secs(180));
        assert_eq!(client.fed_timeout_reconnect, Duration::from_secs(600));
        assert_eq!(client.validate(), Ok(()));
        let server = ServerConfig::default();
        assert_eq!(server.rti_timeout_heart, Duration::from_secs(180));
        assert_eq!(server.rti_timeout_purge, Duration::from_secs(600));
        assert!(matches!(server.validate(), Err(FedProError::Config(_))), "no listener");
    }

    #[test]
    fn default_ports_of_the_four_transports() {
        assert_eq!(parse("tcp://rti.example").port, 15164);
        assert_eq!(parse("tls://rti.example").port, 15165);
        assert_eq!(parse("ws://rti.example").port, 80);
        assert_eq!(parse("wss://rti.example").port, 443);
        assert_eq!(parse("rti.example").port, 15164);
    }

    #[test]
    fn url_forms() {
        assert_eq!(parse("tcp://10.0.0.7:4000"), Endpoint::tcp("10.0.0.7", 4000));
        assert_eq!(parse("TLS://rti.example:9"), Endpoint::tls("rti.example", 9, TlsMode::EncryptionOnly));
        assert_eq!(
            parse("ws://rti.example:8080/hla/fedpro"),
            Endpoint::ws("rti.example", 8080).with_path("/hla/fedpro")
        );
        assert_eq!(parse("ws://rti.example/a?token=1").path, "/a?token=1");
        assert_eq!(parse("ws://rti.example?token=1").path, "/?token=1");
        assert_eq!(parse("wss://rti.example").path, "/");
        assert_eq!(parse("tcp://rti.example:15164/"), Endpoint::tcp("rti.example", 15164));
        assert_eq!(parse("  localhost:1234 "), Endpoint::tcp("localhost", 1234));
    }

    #[test]
    fn ipv6_hosts() {
        assert_eq!(parse("tcp://[::1]:4000"), Endpoint::tcp("::1", 4000));
        assert_eq!(parse("[fe80::1]"), Endpoint::tcp("fe80::1", 15164));
        assert_eq!(parse("::1"), Endpoint::tcp("::1", 15164));
        assert_eq!(parse("wss://[2001:db8::2]:8443/x").to_string(), "wss://[2001:db8::2]:8443/x");
    }

    #[test]
    fn display_round_trips() {
        for text in
            ["tcp://rti.example:15164", "tls://10.1.2.3:15165", "ws://rti.example:80/", "wss://h:443/p/q"]
        {
            assert_eq!(parse(text).to_string(), text);
            assert_eq!(parse(&parse(text).to_string()), parse(text));
        }
        assert_eq!(Endpoint::tcp("rti", 1).authority(), "rti:1");
    }

    #[test]
    fn malformed_endpoints_are_rejected() {
        for text in [
            "",
            "http://rti.example",
            "tcp://",
            "tcp://:15164",
            "tcp://rti.example:port",
            "tcp://rti.example:0",
            "tcp://rti.example:70000",
            "tcp://rti.example/path",
            "tls://rti.example?x=1",
            "tcp://[::1",
            "tcp://[::1]x",
            "tcp://user@rti.example",
            "rti example",
        ] {
            let result: Result<Endpoint, FedProError> = text.parse();
            assert!(
                matches!(&result, Err(FedProError::InvalidEndpoint { input, .. }) if input == text),
                "{text:?} gave {result:?}"
            );
        }
    }

    #[test]
    fn builders() {
        let anchors = TrustAnchors::Pem(b"pem".to_vec());
        let endpoint = Endpoint::wss("rti", 443, TlsMode::ServerAuth(anchors.clone()))
            .with_path("fedpro")
            .with_server_name("rti.example");
        assert_eq!(endpoint.kind, TransportKind::WebSocketSecure);
        assert_eq!(endpoint.path, "/fedpro");
        assert_eq!(endpoint.tls, TlsMode::ServerAuth(anchors));
        assert_eq!(endpoint.server_name.as_deref(), Some("rti.example"));
        assert!(TransportKind::Tls.is_secure() && !TransportKind::Tls.is_websocket());
        assert!(TransportKind::WebSocket.is_websocket() && !TransportKind::WebSocket.is_secure());
    }

    #[test]
    fn configuration_validation() {
        let mut client = ClientConfig::new(Endpoint::tcp("rti", 1));
        client.fed_int_heart = Duration::ZERO;
        assert!(
            matches!(client.validate(), Err(FedProError::Config(text)) if text.contains("FED_INT_HEART"))
        );
        let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut server = ServerConfig::new(vec![ListenerConfig::tcp(addr), ListenerConfig::ws(addr)]);
        assert_eq!(server.validate(), Ok(()));
        let none = ServerConfig { tls_handshakes_per_address: 0, ..server.clone() };
        assert!(
            matches!(none.validate(), Err(FedProError::Config(text)) if text.contains("tls_handshakes_per_address"))
        );
        server.listeners.push(ListenerConfig { kind: TransportKind::Tls, ..ListenerConfig::tcp(addr) });
        assert!(matches!(server.validate(), Err(FedProError::Config(text)) if text.contains("certificate")));
        let tls = ServerTls::from_pem("cert", "secret key");
        assert!(!format!("{tls:?}").contains("secret"));
    }
}
