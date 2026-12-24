//! The RID (RTI initialization data) of the server: a TOML file plus overrides, resolved into
//! [`ServerSettings`].
//!
//! [`Rid`] is the RID as written: every setting is optional. Command line options are a second [`Rid`]
//! merged over the one read from the file ([`Rid::merge`]). [`Rid::resolve`] fills in the defaults, reads
//! the password from where the RID says it is, and validates the result. The settings of the engine
//! ([`RtiConfig`]) are part of the same file: every key the engine knows is accepted and handed to it.
//!
//! The file `microrti.example.toml` in this crate documents every setting.
//!
//! [`ServerSettings::provenance`] tells where each effective value came from (the default, the RID file,
//! the environment or the command line); the `[admin]` table ([`AdminSettings`]) configures the HTTP
//! administration API, off by default.

mod admin;
mod provenance;

pub use admin::{
    AdminListen, AdminSettings, AdminToken, DEFAULT_ADMIN_PORT, DEFAULT_EVENT_LOG_CAPACITY,
    DEFAULT_EVENT_LOG_FILES_TO_KEEP, DEFAULT_EVENT_LOG_MAX_FILE_SIZE_MB, DEFAULT_LAST_VALUES,
    DEFAULT_TRACE_DIRECTORY, MAX_EVENT_LOG_CAPACITY, MAX_LAST_VALUES, RidAdmin, TokenOrigin,
};
pub use provenance::{Provenance, SettingSource};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use microrti_engine::RtiConfig;
use microrti_fedpro::frame::DEFAULT_MAX_MESSAGE_SIZE;
use microrti_fedpro::{
    DEFAULT_TLS_HANDSHAKES_PER_ADDRESS, FedProError, ListenerConfig, RTI_TIMEOUT_HEART, RTI_TIMEOUT_PURGE,
    ServerConfig, ServerTls, TransportKind,
};
use microrti_fom::{FomUrlPolicy, FomUrlReader};
use serde::Deserialize;

use crate::host_names::FederateHostNames;

/// Default period of the engine tick.
pub const DEFAULT_TICK_PERIOD: Duration = Duration::from_millis(100);

/// Smallest accepted value of `max_message_size`, in bytes.
pub const MIN_MESSAGE_SIZE: usize = 1024;

/// Largest accepted value of `max_message_size`: what the 4-byte packet size of the protocol header can
/// express (12.13.4.5).
pub const MAX_MESSAGE_SIZE: usize = u32::MAX as usize;

/// Default of `service_report_directory`, relative to the working directory.
pub const DEFAULT_SERVICE_REPORT_DIRECTORY: &str = "microrti-service-reports";

/// Default of `name`, the name of the server shown by the administration API.
pub const DEFAULT_SERVER_NAME: &str = "microrti";

/// Longest accepted `name`, in characters.
pub const MAX_SERVER_NAME: usize = 128;

/// The top-level RID keys that belong to the server; every other accepted key belongs to the engine.
const SERVER_KEYS: [&str; 22] = [
    "name",
    "admin",
    "listener",
    "websocket_allowed_origins",
    "tls_certificate_chain",
    "tls_private_key",
    "tls_self_signed",
    "tls_handshakes_per_address",
    "rti_timeout_heart",
    "RTI_TIMEOUT_HEART",
    "rti_timeout_purge",
    "RTI_TIMEOUT_PURGE",
    "max_message_size",
    "tick_period_ms",
    "service_report_directory",
    "save_directory",
    "fom_urls",
    "fom_url_directory",
    "fom_url_timeout",
    "fom_url_root_certificates",
    "federate_host_names",
    "log_level",
];

/// The keys of the `[authorization]` table that the server resolves before the engine sees the table.
const PASSWORD_SOURCE_KEYS: [&str; 2] = ["password_env", "password_file"];

/// The keys of the server, in whichever table, that take a string; those of the engine are found in its
/// settings, those of `[admin]` in [`admin::ADMIN_STRING_KEYS`].
const SERVER_STRING_KEYS: [&str; 14] = [
    "name",
    "transport",
    "address",
    "tls_certificate_chain",
    "tls_private_key",
    "service_report_directory",
    "save_directory",
    "fom_urls",
    "fom_url_directory",
    "fom_url_root_certificates",
    "federate_host_names",
    "log_level",
    "password_env",
    "password_file",
];

/// A RID that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SettingsError {
    /// A file named by the RID or on the command line cannot be read.
    #[error("cannot read {}: {reason}", .path.display())]
    Read {
        /// The file.
        path: PathBuf,
        /// What the system reported.
        reason: String,
    },
    /// The RID is not valid TOML, or a value has the wrong type; the message says where, and what to write
    /// when a string was written without quotes.
    #[error("{origin}: {message}")]
    Syntax {
        /// The file name, or a description of where the text came from.
        origin: String,
        /// The parser's message, with line and column.
        message: String,
    },
    /// A setting has a value the RTI cannot work with.
    #[error("invalid setting `{key}`: {message}")]
    Invalid {
        /// The RID key, for example `rti_timeout_heart` or `authorization.password_env`.
        key: String,
        /// What is wrong and what is accepted.
        message: String,
    },
}

fn invalid(key: impl Into<String>, message: impl Into<String>) -> SettingsError {
    SettingsError::Invalid { key: key.into(), message: message.into() }
}

/// Verbosity of the log.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum LogLevel {
    /// Failures only.
    Error,
    /// Failures and anomalies.
    Warn,
    /// Listeners, sessions, federation executions, joins and resigns, failed TLS handshakes (the default).
    #[default]
    Info,
    /// Every service call that fails, protocol details.
    Debug,
    /// Everything.
    Trace,
}

impl LogLevel {
    /// The level as written in the RID.
    pub const fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "error",
            LogLevel::Warn => "warn",
            LogLevel::Info => "info",
            LogLevel::Debug => "debug",
            LogLevel::Trace => "trace",
        }
    }
}

impl fmt::Display for LogLevel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for LogLevel {
    type Err = SettingsError;

    fn from_str(text: &str) -> Result<Self, SettingsError> {
        match text.trim().to_ascii_lowercase().as_str() {
            "error" => Ok(LogLevel::Error),
            "warn" | "warning" => Ok(LogLevel::Warn),
            "info" => Ok(LogLevel::Info),
            "debug" => Ok(LogLevel::Debug),
            "trace" => Ok(LogLevel::Trace),
            other => Err(invalid(
                "log_level",
                format!("`{other}` is not a log level (error, warn, info, debug or trace)"),
            )),
        }
    }
}

/// Which FOM modules and MIMs that federates name by URL (12.13.3.3 a) 1)) the RTI reads: the RID keys
/// `fom_urls` and `fom_url_directory`. Modules sent by content or as a Zip archive are not concerned.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FomUrls {
    /// Every `file:` URL of an absolute path the RTI can read, and every `http:` and `https:` URL
    /// ([`FomUrlPolicy::unrestricted`]): `fom_urls = "all"`, the default. Any federate that reaches the
    /// RTI has it read the files of its host and request any address its host reaches.
    #[default]
    All,
    /// None ([`FomUrlPolicy::refused`]): `fom_urls = "none"`. Federates send the content of their
    /// modules.
    None,
    /// Only the regular files of this directory, named by `file:` URLs, a relative one relative to it
    /// ([`FomUrlPolicy::directory`]): `fom_url_directory`. Nothing outside it is read, also through `..`
    /// or a symbolic link, and `http:` and `https:` URLs are refused.
    Directory(PathBuf),
}

/// What the MOM attribute `HLAfederateHost` (Table 19) says of the federates: the RID key
/// `federate_host_names`. Every federate may read it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostNameSource {
    /// The address of the peer, the loopback address included ([`FederateHostNames::addresses`]):
    /// `federate_host_names = "addresses"`, the default.
    #[default]
    Addresses,
    /// The name of this computer for a federate on it, the address of the peer for the others
    /// ([`FederateHostNames::local`]): `federate_host_names = "local"`.
    Local,
    /// The same, and for a federate on another computer the name the DNS gives its address
    /// ([`FederateHostNames::dns`]): `federate_host_names = "dns"`.
    Dns,
}

impl HostNameSource {
    /// The value as written in the RID.
    pub const fn as_str(self) -> &'static str {
        match self {
            HostNameSource::Addresses => "addresses",
            HostNameSource::Local => "local",
            HostNameSource::Dns => "dns",
        }
    }
}

impl fmt::Display for HostNameSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HostNameSource {
    type Err = SettingsError;

    fn from_str(text: &str) -> Result<Self, SettingsError> {
        match text.trim().to_ascii_lowercase().as_str() {
            "addresses" => Ok(HostNameSource::Addresses),
            "local" => Ok(HostNameSource::Local),
            "dns" => Ok(HostNameSource::Dns),
            _ => Err(invalid(
                "federate_host_names",
                format!(
                    "`{text}` is not accepted: addresses (the address of every federate), local (the name of \
                     this computer for the federates on it) or dns (also the DNS names of the other computers)"
                ),
            )),
        }
    }
}

impl From<HostNameSource> for FederateHostNames {
    fn from(source: HostNameSource) -> Self {
        match source {
            HostNameSource::Addresses => FederateHostNames::addresses(),
            HostNameSource::Local => FederateHostNames::local(),
            HostNameSource::Dns => FederateHostNames::dns(),
        }
    }
}

/// One listening address of the RTI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListenerSettings {
    /// Transport spoken on the address (12.13.5).
    pub transport: TransportKind,
    /// Address to bind; port 0 lets the system choose.
    pub address: SocketAddr,
}

impl ListenerSettings {
    /// A listener.
    pub const fn new(transport: TransportKind, address: SocketAddr) -> Self {
        ListenerSettings { transport, address }
    }

    /// A listener on the loopback interface with a port chosen by the system.
    pub const fn loopback(transport: TransportKind) -> Self {
        ListenerSettings::new(transport, SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }

    /// Parses the two values of a `[[listener]]` table: the transport (`tcp`, `tls`, `ws`, `wss`) and the
    /// bind address (`IP[:port]`, an IPv6 address in brackets when a port follows, or `localhost[:port]`).
    /// A missing port is the default port of the transport.
    pub fn parse(transport: &str, address: &str) -> Result<Self, SettingsError> {
        let kind = match transport.trim().to_ascii_lowercase().as_str() {
            "tcp" => TransportKind::Tcp,
            "tls" => TransportKind::Tls,
            "ws" => TransportKind::WebSocket,
            "wss" => TransportKind::WebSocketSecure,
            other => {
                return Err(invalid(
                    "listener.transport",
                    format!("`{other}` is not a transport (tcp, tls, ws or wss)"),
                ));
            }
        };
        let text = address.trim();
        let (host, port) = match text.strip_prefix("localhost") {
            Some("") => ("127.0.0.1".to_owned(), ""),
            Some(port) if port.starts_with(':') => ("127.0.0.1".to_owned(), port),
            _ => (text.to_owned(), ""),
        };
        let candidate = format!("{host}{port}");
        if let Ok(address) = candidate.parse::<SocketAddr>() {
            return Ok(ListenerSettings::new(kind, address));
        }
        let bare = candidate.strip_prefix('[').and_then(|rest| rest.strip_suffix(']')).unwrap_or(&candidate);
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Ok(ListenerSettings::new(kind, SocketAddr::new(ip, kind.default_port())));
        }
        Err(invalid(
            "listener.address",
            format!(
                "`{text}` is not a bind address; write an IP address with an optional port, for example \
                 0.0.0.0:{}, [::]:{} or 127.0.0.1",
                kind.default_port(),
                kind.default_port()
            ),
        ))
    }

    /// The textual form `transport://address:port`, which is also an RTI address for federates when the
    /// address is not the unspecified one.
    pub fn url(&self) -> String {
        format!("{}://{}", self.transport.scheme(), self.address)
    }
}

impl fmt::Display for ListenerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url())
    }
}

/// Where the certificate of the `tls` and `wss` listeners comes from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TlsSettings {
    /// No certificate: the RTI cannot have `tls` or `wss` listeners.
    #[default]
    None,
    /// A certificate chain (leaf first) and its private key, each in a PEM file.
    PemFiles {
        /// The certificate chain.
        certificate_chain: PathBuf,
        /// The private key (PKCS#8, PKCS#1 or SEC1).
        private_key: PathBuf,
    },
    /// A certificate chain and its private key held in memory.
    Pem(ServerTls),
    /// A self-signed certificate generated at every start, for the encryption-only mode of 12.13.5.1:
    /// federates cannot validate it.
    SelfSigned,
}

impl TlsSettings {
    /// `true` unless no certificate is configured.
    pub fn is_configured(&self) -> bool {
        !matches!(self, TlsSettings::None)
    }

    /// Reads or generates the certificate and checks that it is usable PEM. A generated one is valid for
    /// the addresses of the listeners and for `extra`, the address of the administration listener.
    fn load(
        &self,
        listeners: &[ListenerSettings],
        extra: Option<IpAddr>,
    ) -> Result<Option<ServerTls>, SettingsError> {
        let read = |path: &Path| {
            std::fs::read(path)
                .map_err(|error| SettingsError::Read { path: path.to_owned(), reason: error.to_string() })
        };
        let (tls, chain_origin, key_origin) = match self {
            TlsSettings::None => return Ok(None),
            TlsSettings::PemFiles { certificate_chain, private_key } => (
                ServerTls::from_pem(read(certificate_chain)?, read(private_key)?),
                certificate_chain.display().to_string(),
                private_key.display().to_string(),
            ),
            TlsSettings::Pem(tls) => (tls.clone(), "the PEM text".to_owned(), "the PEM text".to_owned()),
            TlsSettings::SelfSigned => return self_signed(listeners, extra).map(Some),
        };
        let mut reader: &[u8] = &tls.certificate_chain_pem;
        let certificates = rustls_pemfile::certs(&mut reader)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| invalid("tls_certificate_chain", format!("{chain_origin}: {error}")))?;
        if certificates.is_empty() {
            return Err(invalid("tls_certificate_chain", format!("{chain_origin} holds no PEM certificate")));
        }
        let mut reader: &[u8] = &tls.private_key_pem;
        match rustls_pemfile::private_key(&mut reader) {
            Ok(Some(_)) => {}
            // The PEM parser skips or cannot read an encrypted key: the check below names it.
            Ok(None) | Err(_) if tls.private_key_is_encrypted() => {}
            Ok(None) => {
                return Err(invalid(
                    "tls_private_key",
                    format!("{key_origin} holds no PEM private key (PKCS#8, PKCS#1 or SEC1)"),
                ));
            }
            Err(error) => return Err(invalid("tls_private_key", format!("{key_origin}: {error}"))),
        }
        // What TLS can use: the kind of key, the leaf certificate, the two together.
        match tls.check() {
            Ok(()) => Ok(Some(tls)),
            Err(FedProError::Config(text)) => Err(match text.strip_prefix("private key: ") {
                Some(problem) => invalid("tls_private_key", format!("{key_origin}: {problem}")),
                None => invalid("tls_certificate_chain", format!("{chain_origin}: {text}")),
            }),
            Err(error) => Err(invalid("tls_certificate_chain", format!("{chain_origin}: {error}"))),
        }
    }
}

/// Generates the ephemeral certificate of [`TlsSettings::SelfSigned`], valid for the local host and for
/// the specific addresses of the listeners.
fn self_signed(listeners: &[ListenerSettings], extra: Option<IpAddr>) -> Result<ServerTls, SettingsError> {
    let mut names: BTreeSet<String> =
        ["localhost", "127.0.0.1", "::1"].into_iter().map(str::to_owned).collect();
    for ip in listeners.iter().map(|listener| listener.address.ip()).chain(extra) {
        if !ip.is_unspecified() {
            names.insert(ip.to_string());
        }
    }
    let names: Vec<String> = names.into_iter().collect();
    let generated = rcgen::generate_simple_self_signed(names).map_err(|error| {
        invalid("tls_self_signed", format!("cannot generate the self-signed certificate: {error}"))
    })?;
    Ok(ServerTls::from_pem(generated.cert.pem(), generated.signing_key.serialize_pem()))
}

/// One `[[listener]]` table of the RID, as written.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RidListener {
    /// `tcp`, `tls`, `ws` or `wss`.
    pub transport: String,
    /// The bind address, `IP[:port]`.
    pub address: String,
}

impl RidListener {
    /// Splits the command line form `[transport://]address[:port]`; without a transport it is `tcp`.
    pub fn from_url(text: &str) -> RidListener {
        let text = text.trim();
        let (transport, address) = text.split_once("://").unwrap_or(("tcp", text));
        RidListener { transport: transport.to_owned(), address: address.trim_end_matches('/').to_owned() }
    }
}

/// The `[authorization]` table of the RID, as written (4.1.7, 12.5, 12.6).
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RidAuthorization {
    /// Whether the RTI performs authorization.
    pub enabled: Option<bool>,
    /// Name of the authorization service.
    pub authorizer: Option<String>,
    /// The global password of the `HLAauthorizer`, in the RID itself.
    pub password: Option<String>,
    /// Name of the environment variable that holds the password.
    pub password_env: Option<String>,
    /// File that holds the password (line ends at the end of the file are not part of it).
    pub password_file: Option<PathBuf>,
    /// The `[authorization.federation_passwords]` table: a password of its own for some federation
    /// executions, `Name = "password"`, `Name_file = "file"` or `Name_env = "VARIABLE"`.
    pub federation_passwords: Option<BTreeMap<String, String>>,
}

impl RidAuthorization {
    fn has_password_source(&self) -> bool {
        self.password.is_some() || self.password_env.is_some() || self.password_file.is_some()
    }
}

impl fmt::Debug for RidAuthorization {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The password stays out of logs.
        f.debug_struct("RidAuthorization")
            .field("enabled", &self.enabled)
            .field("authorizer", &self.authorizer)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("password_env", &self.password_env)
            .field("password_file", &self.password_file)
            .field("federation_passwords", &self.federation_passwords.as_ref().map(|table| table.len()))
            .finish()
    }
}

/// The RID as written: every setting is optional. See `microrti.example.toml` for the meaning and the
/// default of each key.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Rid {
    /// The `[[listener]]` tables. `None` selects the default listeners.
    #[serde(rename = "listener")]
    pub listeners: Option<Vec<RidListener>>,
    /// Browser origins (`scheme://host[:port]`) allowed to connect to the `ws` and `wss` listeners.
    pub websocket_allowed_origins: Option<Vec<String>>,
    /// PEM file with the certificate chain of the `tls` and `wss` listeners.
    pub tls_certificate_chain: Option<PathBuf>,
    /// PEM file with the private key of the certificate.
    pub tls_private_key: Option<PathBuf>,
    /// Generate an ephemeral self-signed certificate instead of reading one.
    pub tls_self_signed: Option<bool>,
    /// Connections in their TLS handshakes one address may have on the `tls` and `wss` listeners.
    pub tls_handshakes_per_address: Option<u64>,
    /// `RTI_TIMEOUT_HEART` in seconds (Table 31).
    #[serde(alias = "RTI_TIMEOUT_HEART")]
    pub rti_timeout_heart: Option<f64>,
    /// `RTI_TIMEOUT_PURGE` in seconds (Table 31).
    #[serde(alias = "RTI_TIMEOUT_PURGE")]
    pub rti_timeout_purge: Option<f64>,
    /// Largest message accepted from a federate, in bytes.
    pub max_message_size: Option<u64>,
    /// Period of the engine tick in milliseconds.
    pub tick_period_ms: Option<u64>,
    /// Directory of the MOM service report logs (11.5.2).
    pub service_report_directory: Option<PathBuf>,
    /// Directory of the federation saves (4.1.2); without it they are kept in memory.
    pub save_directory: Option<PathBuf>,
    /// `all` or `none`: which FOM modules and MIMs named by URL are read, when `fom_url_directory` does
    /// not name a directory.
    pub fom_urls: Option<String>,
    /// The only directory from which FOM modules and MIMs named by `file:` URL are read.
    pub fom_url_directory: Option<PathBuf>,
    /// Time limit for all the modules one call names by URL, together, in seconds.
    pub fom_url_timeout: Option<f64>,
    /// PEM file of the certificates `https:` servers are verified against, instead of the trust store
    /// of the system.
    pub fom_url_root_certificates: Option<PathBuf>,
    /// `addresses`, `local` or `dns`: what the MOM attribute `HLAfederateHost` says of the federates.
    pub federate_host_names: Option<String>,
    /// `error`, `warn`, `info`, `debug` or `trace`.
    pub log_level: Option<String>,
    /// The `[authorization]` table.
    pub authorization: RidAuthorization,
    /// The settings of the engine found in the same file, before the `authorization` values above are
    /// applied to them.
    #[serde(skip)]
    pub engine: RtiConfig,
    /// The name of the server, shown by the administration API.
    pub name: Option<String>,
    /// The `[admin]` table: the HTTP administration API.
    pub admin: RidAdmin,
}

impl Rid {
    /// Parses a RID. Relative paths are left as they are.
    pub fn from_toml(text: &str) -> Result<Rid, SettingsError> {
        Rid::parse(text, "RID")
    }

    /// Reads a RID file. Relative paths in it are relative to the directory of the file.
    pub fn from_file(path: &Path) -> Result<Rid, SettingsError> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| SettingsError::Read { path: path.to_owned(), reason: error.to_string() })?;
        let mut rid = Rid::parse(&text, &path.display().to_string())?;
        if let Some(directory) = path.parent() {
            let anchor = |file: &mut Option<PathBuf>| {
                if let Some(file) = file
                    && file.is_relative()
                {
                    *file = directory.join(&*file);
                }
            };
            anchor(&mut rid.tls_certificate_chain);
            anchor(&mut rid.tls_private_key);
            anchor(&mut rid.service_report_directory);
            anchor(&mut rid.save_directory);
            // An empty value stays empty, and is refused: anchored, it would offer the directory of the
            // RID, which often holds a password file or a private key.
            if rid.fom_url_directory.as_ref().is_some_and(|directory| !directory.as_os_str().is_empty()) {
                anchor(&mut rid.fom_url_directory);
            }
            anchor(&mut rid.fom_url_root_certificates);
            anchor(&mut rid.authorization.password_file);
            if let Some(table) = &mut rid.authorization.federation_passwords {
                for (key, value) in table.iter_mut() {
                    if key.ends_with("_file") && Path::new(value.as_str()).is_relative() {
                        *value = directory.join(&*value).display().to_string();
                    }
                }
            }
            rid.admin.anchor(directory);
        }
        Ok(rid)
    }

    fn parse(text: &str, origin: &str) -> Result<Rid, SettingsError> {
        let syntax = |error: toml::de::Error| {
            let mut message = syntax_message(text, &error);
            if let Some(hint) = unquoted_string_hint(text, &error) {
                message.push('\n');
                message.push_str(&hint);
            }
            SettingsError::Syntax { origin: origin.to_owned(), message }
        };
        let table: toml::Table = toml::from_str(text).map_err(syntax)?;
        check_keys(&table)?;
        let mut rid: Rid = toml::from_str(text).map_err(syntax)?;
        rid.engine = toml::from_str(text).map_err(syntax)?;
        Ok(rid)
    }

    /// Lays `overrides` over this RID: every setting present in `overrides` replaces the one here. A
    /// password source in `overrides` replaces whichever source this RID names.
    pub fn merge(&mut self, overrides: Rid) {
        fn take<T>(target: &mut Option<T>, value: Option<T>) {
            if value.is_some() {
                *target = value;
            }
        }
        take(&mut self.listeners, overrides.listeners);
        // The two ways of providing a certificate exclude each other: the one in `overrides` wins.
        if overrides.tls_self_signed == Some(true) {
            self.tls_certificate_chain = None;
            self.tls_private_key = None;
        } else if overrides.tls_certificate_chain.is_some() || overrides.tls_private_key.is_some() {
            self.tls_self_signed = None;
        }
        take(&mut self.websocket_allowed_origins, overrides.websocket_allowed_origins);
        take(&mut self.tls_certificate_chain, overrides.tls_certificate_chain);
        take(&mut self.tls_private_key, overrides.tls_private_key);
        take(&mut self.tls_self_signed, overrides.tls_self_signed);
        take(&mut self.tls_handshakes_per_address, overrides.tls_handshakes_per_address);
        take(&mut self.rti_timeout_heart, overrides.rti_timeout_heart);
        take(&mut self.rti_timeout_purge, overrides.rti_timeout_purge);
        take(&mut self.max_message_size, overrides.max_message_size);
        take(&mut self.tick_period_ms, overrides.tick_period_ms);
        take(&mut self.service_report_directory, overrides.service_report_directory);
        take(&mut self.save_directory, overrides.save_directory);
        // `fom_urls` and `fom_url_directory` exclude each other: the one in `overrides` wins.
        if overrides.fom_urls.is_some() {
            self.fom_url_directory = None;
        } else if overrides.fom_url_directory.is_some() {
            self.fom_urls = None;
        }
        take(&mut self.fom_urls, overrides.fom_urls);
        take(&mut self.fom_url_directory, overrides.fom_url_directory);
        take(&mut self.fom_url_timeout, overrides.fom_url_timeout);
        take(&mut self.fom_url_root_certificates, overrides.fom_url_root_certificates);
        take(&mut self.federate_host_names, overrides.federate_host_names);
        take(&mut self.log_level, overrides.log_level);
        take(&mut self.name, overrides.name);
        self.admin.merge(overrides.admin);
        let replace_password = overrides.authorization.has_password_source();
        take(&mut self.authorization.enabled, overrides.authorization.enabled);
        take(&mut self.authorization.authorizer, overrides.authorization.authorizer);
        if replace_password {
            self.authorization.password = overrides.authorization.password;
            self.authorization.password_env = overrides.authorization.password_env;
            self.authorization.password_file = overrides.authorization.password_file;
        }
    }

    /// The keys this RID sets, by their RID name, with `true` for a secret it takes from the environment.
    /// `fom_urls` and `fom_url_directory`, and the three sources of the password, are each reported as the
    /// setting they give.
    fn present_keys(&self) -> Vec<(&'static str, bool)> {
        let mut keys = Vec::new();
        let mut note = |key: &'static str, present: bool| {
            if present {
                keys.push((key, false));
            }
        };
        note("name", self.name.is_some());
        note("listener", self.listeners.is_some());
        note("websocket_allowed_origins", self.websocket_allowed_origins.is_some());
        note("tls_certificate_chain", self.tls_certificate_chain.is_some());
        note("tls_private_key", self.tls_private_key.is_some());
        note("tls_self_signed", self.tls_self_signed.is_some());
        note("tls_handshakes_per_address", self.tls_handshakes_per_address.is_some());
        note("rti_timeout_heart", self.rti_timeout_heart.is_some());
        note("rti_timeout_purge", self.rti_timeout_purge.is_some());
        note("max_message_size", self.max_message_size.is_some());
        note("tick_period_ms", self.tick_period_ms.is_some());
        note("service_report_directory", self.service_report_directory.is_some());
        note("save_directory", self.save_directory.is_some());
        note("fom_urls", self.fom_urls.is_some());
        note("fom_url_directory", self.fom_url_directory.is_some());
        note("fom_url_timeout", self.fom_url_timeout.is_some());
        note("fom_url_root_certificates", self.fom_url_root_certificates.is_some());
        note("federate_host_names", self.federate_host_names.is_some());
        note("log_level", self.log_level.is_some());
        note("authorization.enabled", self.authorization.enabled.is_some());
        note("authorization.authorizer", self.authorization.authorizer.is_some());
        if self.authorization.has_password_source() {
            keys.push(("authorization.password", self.authorization.password_env.is_some()));
        }
        if let Some(table) = &self.authorization.federation_passwords {
            keys.push(("authorization.federation_passwords", table.keys().any(|key| key.ends_with("_env"))));
        }
        self.admin.present_keys(&mut keys);
        keys
    }

    /// Fills in the defaults, fetches the password and validates: the effective settings. Every setting
    /// this RID gives has the source [`SettingSource::Rid`] (or [`SettingSource::Environment`] for a secret
    /// read from the environment).
    pub fn resolve(self) -> Result<ServerSettings, SettingsError> {
        self.resolve_from(None, &BTreeSet::new())
    }

    /// [`Rid::resolve`] for a RID read from `file`, where the keys in `overridden` came from the overrides.
    fn resolve_from(
        self,
        file: Option<&Path>,
        overridden: &BTreeSet<&'static str>,
    ) -> Result<ServerSettings, SettingsError> {
        let mut provenance = Provenance::default();
        provenance.set_rid_file(file.map(Path::to_path_buf));
        for (key, from_environment) in self.present_keys() {
            let source = if from_environment {
                SettingSource::Environment
            } else if overridden.contains(key) {
                SettingSource::CommandLine
            } else {
                SettingSource::Rid
            };
            provenance.set(key, source);
        }
        let mut settings = self.resolve_values()?;
        settings.provenance = provenance;
        Ok(settings)
    }

    fn resolve_values(self) -> Result<ServerSettings, SettingsError> {
        let tls = match (self.tls_certificate_chain, self.tls_private_key, self.tls_self_signed == Some(true))
        {
            (None, None, false) => TlsSettings::None,
            (None, None, true) => TlsSettings::SelfSigned,
            (Some(certificate_chain), Some(private_key), false) => {
                TlsSettings::PemFiles { certificate_chain, private_key }
            }
            (Some(_), Some(_), true) => {
                return Err(invalid(
                    "tls_self_signed",
                    "cannot be combined with tls_certificate_chain and tls_private_key: choose one",
                ));
            }
            (Some(_), None, _) => {
                return Err(invalid(
                    "tls_private_key",
                    "missing: tls_certificate_chain is set, the private key of the certificate is needed too",
                ));
            }
            (None, Some(_), _) => {
                return Err(invalid(
                    "tls_certificate_chain",
                    "missing: tls_private_key is set, the certificate chain is needed too",
                ));
            }
        };
        let listeners = match self.listeners {
            Some(listeners) => listeners
                .iter()
                .map(|listener| ListenerSettings::parse(&listener.transport, &listener.address))
                .collect::<Result<Vec<_>, _>>()?,
            None => default_listeners(tls.is_configured()),
        };

        let mut engine = self.engine;
        let authorization = self.authorization;
        if let Some(enabled) = authorization.enabled {
            engine.authorization.enabled = enabled;
        }
        if let Some(authorizer) = authorization.authorizer {
            engine.authorization.authorizer = authorizer;
        }
        let sources = [
            authorization.password.is_some(),
            authorization.password_env.is_some(),
            authorization.password_file.is_some(),
        ];
        if sources.iter().filter(|given| **given).count() > 1 {
            return Err(invalid(
                "authorization.password",
                "the password is given more than once: use only one of password, password_env and \
                 password_file",
            ));
        }
        engine.authorization.federation_passwords = match &authorization.federation_passwords {
            Some(table) => federation_passwords(table, engine.authorization.enabled)?,
            None => BTreeMap::new(),
        };
        if let Some(password) = authorization.password {
            engine.authorization.password = password;
        } else if engine.authorization.enabled {
            // The password is only fetched when it is going to be used.
            if let Some(variable) = authorization.password_env {
                engine.authorization.password = password_from_env(&variable)?;
            } else if let Some(file) = authorization.password_file {
                engine.authorization.password = password_from_file(&file)?;
            }
        }

        let fom_urls = match (self.fom_urls, self.fom_url_directory) {
            (None, None) => FomUrls::All,
            (None, Some(directory)) => FomUrls::Directory(directory),
            (Some(value), None) => match value.trim().to_ascii_lowercase().as_str() {
                "all" => FomUrls::All,
                "none" => FomUrls::None,
                _ => {
                    return Err(invalid(
                        "fom_urls",
                        format!(
                            "`{value}` is not accepted: all (every file, http and https URL) or none; to read \
                             the files of one directory, set fom_url_directory instead"
                        ),
                    ));
                }
            },
            (Some(_), Some(_)) => {
                return Err(invalid(
                    "fom_urls",
                    "cannot be combined with fom_url_directory, which reads the files of one directory only: \
                     choose one",
                ));
            }
        };
        let settings = ServerSettings {
            listeners,
            websocket_allowed_origins: self.websocket_allowed_origins.unwrap_or_default(),
            tls,
            tls_handshakes_per_address: match self.tls_handshakes_per_address {
                Some(count) => usize::try_from(count).unwrap_or(usize::MAX),
                None => DEFAULT_TLS_HANDSHAKES_PER_ADDRESS,
            },
            rti_timeout_heart: match self.rti_timeout_heart {
                Some(seconds) => timeout("rti_timeout_heart", seconds)?,
                None => RTI_TIMEOUT_HEART,
            },
            rti_timeout_purge: match self.rti_timeout_purge {
                Some(seconds) => timeout("rti_timeout_purge", seconds)?,
                None => RTI_TIMEOUT_PURGE,
            },
            max_message_size: match self.max_message_size {
                Some(size) => usize::try_from(size).unwrap_or(usize::MAX),
                None => DEFAULT_MAX_MESSAGE_SIZE,
            },
            tick_period: self.tick_period_ms.map_or(DEFAULT_TICK_PERIOD, Duration::from_millis),
            service_report_directory: self
                .service_report_directory
                .unwrap_or_else(|| PathBuf::from(DEFAULT_SERVICE_REPORT_DIRECTORY)),
            save_directory: self.save_directory,
            fom_urls,
            fom_url_timeout: match self.fom_url_timeout {
                Some(seconds) => fom_url_timeout(seconds)?,
                None => FomUrlReader::DEFAULT_TIMEOUT,
            },
            fom_url_root_certificates: self.fom_url_root_certificates,
            federate_host_names: match self.federate_host_names {
                Some(source) => source.parse()?,
                None => HostNameSource::default(),
            },
            log_level: match self.log_level {
                Some(level) => level.parse()?,
                None => LogLevel::default(),
            },
            engine,
            name: match self.name {
                Some(name) => server_name(name)?,
                None => DEFAULT_SERVER_NAME.to_owned(),
            },
            admin: self.admin.resolve()?,
            provenance: Provenance::default(),
        };
        settings.validate()?;
        Ok(settings)
    }
}

/// The message of a TOML error: the parser's, which shows the line of the error, unless that line holds
/// a secret (see [`is_secret_key`]). Then only the position and the description are given, without the
/// value found: a typing error in the RID must not put the password in a terminal or a log.
fn syntax_message(text: &str, error: &toml::de::Error) -> String {
    let full = error.to_string().trim_end().to_owned();
    let Some(span) = error.span() else { return full };
    let start = text.get(..span.start).and_then(|before| before.rfind('\n')).map_or(0, |end| end + 1);
    let end = text
        .get(span.end.max(span.start)..)
        .and_then(|after| after.find('\n'))
        .map_or(text.len(), |end| span.end.max(span.start) + end);
    let Some(lines) = text.get(start..end) else { return full };
    // Every line of the table of the federation passwords is a secret.
    let table = text
        .get(..start)
        .and_then(|before| before.lines().rev().find(|line| line.trim_start().starts_with('[')));
    let in_passwords = table.is_some_and(|header| header.contains("federation_passwords"));
    if !in_passwords && !lines.lines().any(holds_secret) {
        return full;
    }
    let line = text.get(..start).map_or(0, |before| before.matches('\n').count()) + 1;
    let column = text.get(start..span.start).map_or(0, |before| before.chars().count()) + 1;
    // The parser describes what it expected; serde's type and value errors also show the value found.
    let description = error.message().trim();
    let description = match description.strip_prefix("invalid type: ") {
        Some(found) => match found.rsplit_once(", expected ") {
            Some((_, expected)) => format!("a value of another type, expected {expected}"),
            None => "a value of another type".to_owned(),
        },
        None if description.starts_with("invalid value") => "an invalid value".to_owned(),
        None => description.to_owned(),
    };
    format!(
        "TOML parse error at line {line}, column {column}: {description} (the line is not shown, since it \
         holds a secret)"
    )
}

/// True when a line of the RID gives a value to a secret key (`password = ...`, also in a dotted key or
/// an inline table).
fn holds_secret(line: &str) -> bool {
    if line.contains("federation_passwords") {
        return true;
    }
    let mut rest = line;
    while let Some((before, after)) = rest.split_once('=') {
        let key = before.rsplit([',', '{', ' ', '\t']).find(|piece| !piece.is_empty()).unwrap_or_default();
        if is_secret_key(key) {
            return true;
        }
        rest = after;
    }
    false
}

/// True for a key whose value is a secret: `password`, and any key whose last part names a password, a
/// passphrase, a secret or a token, except `password_env` and `password_file`, whose values only say
/// where the password is. (`tls_private_key` holds the path of a file, not the key.)
fn is_secret_key(key: &str) -> bool {
    let name =
        key.rsplit('.').next().unwrap_or_default().trim().trim_matches(['"', '\'']).to_ascii_lowercase();
    if PASSWORD_SOURCE_KEYS.contains(&name.as_str()) {
        return false;
    }
    ["password", "passphrase", "secret", "token"].iter().any(|word| name.contains(word))
}

/// A hint for a string value written without quotes, which TOML reads as something else or not at all:
/// `log_level = info` is "an invalid float". `None` unless the line of the error gives an unquoted value
/// to a key that takes a string. The value of a secret key is not repeated.
fn unquoted_string_hint(text: &str, error: &toml::de::Error) -> Option<String> {
    let at = error.span()?.start;
    let start = text.get(..at)?.rfind('\n').map_or(0, |end| end + 1);
    let end = text.get(at..)?.find('\n').map_or(text.len(), |end| at + end);
    let (key, value) = text.get(start..end)?.split_once('=')?;
    let key = key.trim().rsplit('.').next()?.trim().trim_matches(['"', '\'']);
    let value = value.split('#').next()?.trim();
    if value.is_empty() || value.contains(['"', '\'']) || value.starts_with('{') {
        return None;
    }
    let mut string_keys: BTreeSet<String> =
        SERVER_STRING_KEYS.into_iter().chain(admin::ADMIN_STRING_KEYS).map(str::to_owned).collect();
    if let Ok(engine) = toml::Table::try_from(RtiConfig::default()) {
        collect_string_keys(&engine, &mut string_keys);
    }
    let shown = if is_secret_key(key) { "..." } else { value };
    string_keys
        .contains(key)
        .then(|| format!("hint: `{key}` takes a string, written in quotes: {key} = \"{shown}\""))
}

/// The keys of `table` and of the tables in it whose value is a string.
fn collect_string_keys(table: &toml::Table, keys: &mut BTreeSet<String>) {
    for (key, value) in table {
        match value {
            toml::Value::String(_) => {
                keys.insert(key.clone());
            }
            toml::Value::Table(inner) => collect_string_keys(inner, keys),
            _ => {}
        }
    }
}

/// Rejects keys that neither the server nor the engine knows, so that a misspelt setting is not silently
/// ignored.
fn check_keys(table: &toml::Table) -> Result<(), SettingsError> {
    // What the engine accepts is whatever its settings serialize to.
    let engine = toml::Table::try_from(RtiConfig::default()).unwrap_or_default();
    let mut known: BTreeSet<&str> = SERVER_KEYS.into_iter().collect();
    known.extend(engine.keys().map(String::as_str));
    for key in table.keys() {
        if !known.contains(key.as_str()) {
            let list: Vec<&str> = known.iter().copied().filter(|key| !key.starts_with("RTI_")).collect();
            return Err(invalid(key, format!("unknown setting (known: {})", list.join(", "))));
        }
    }
    if let Some(toml::Value::Table(admin)) = table.get("admin") {
        for key in admin.keys() {
            if !admin::ADMIN_KEYS.contains(&key.as_str()) {
                return Err(invalid(
                    format!("admin.{key}"),
                    format!("unknown setting (known: {})", admin::ADMIN_KEYS.join(", ")),
                ));
            }
        }
    }
    if let Some(toml::Value::Table(authorization)) = table.get("authorization") {
        let mut known: BTreeSet<&str> = PASSWORD_SOURCE_KEYS.into_iter().collect();
        if let Some(toml::Value::Table(engine)) = engine.get("authorization") {
            known.extend(engine.keys().map(String::as_str));
        }
        for key in authorization.keys() {
            if !known.contains(key.as_str()) {
                let list: Vec<&str> = known.iter().copied().collect();
                return Err(invalid(
                    format!("authorization.{key}"),
                    format!("unknown setting (known: {})", list.join(", ")),
                ));
            }
        }
    }
    Ok(())
}

/// The listeners of an RTI whose RID names none: TCP on port 15164, and TLS on port 15165 when a
/// certificate is configured (12.13.5).
fn default_listeners(with_tls: bool) -> Vec<ListenerSettings> {
    let any = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
    let mut listeners = vec![ListenerSettings::new(
        TransportKind::Tcp,
        SocketAddr::new(any, TransportKind::Tcp.default_port()),
    )];
    if with_tls {
        listeners.push(ListenerSettings::new(
            TransportKind::Tls,
            SocketAddr::new(any, TransportKind::Tls.default_port()),
        ));
    }
    listeners
}

fn timeout(key: &str, seconds: f64) -> Result<Duration, SettingsError> {
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(invalid(key, format!("{seconds} is not a time in seconds greater than zero")));
    }
    Duration::try_from_secs_f64(seconds).map_err(|_| invalid(key, format!("{seconds} seconds is too long")))
}

/// `fom_url_timeout`: a time greater than zero and at most [`FomUrlReader::MAX_TIMEOUT`].
fn fom_url_timeout(seconds: f64) -> Result<Duration, SettingsError> {
    let time = timeout("fom_url_timeout", seconds)?;
    check_fom_url_timeout(time)?;
    Ok(time)
}

fn check_fom_url_timeout(time: Duration) -> Result<(), SettingsError> {
    if time.is_zero() {
        return Err(invalid("fom_url_timeout", "the time must be greater than zero"));
    }
    if time > FomUrlReader::MAX_TIMEOUT {
        return Err(invalid(
            "fom_url_timeout",
            format!(
                "{} seconds is beyond the limit of {} seconds",
                time.as_secs_f64(),
                FomUrlReader::MAX_TIMEOUT.as_secs()
            ),
        ));
    }
    Ok(())
}

/// The passwords of `[authorization.federation_passwords]` by federation execution: `Name = "password"`,
/// `Name_file = "file"` (read now) or `Name_env = "VARIABLE"` (read now). The files and variables are read
/// only when authorization is enabled; otherwise the names are kept with empty passwords, which the
/// engine does not use.
fn federation_passwords(
    table: &BTreeMap<String, String>,
    enabled: bool,
) -> Result<BTreeMap<String, String>, SettingsError> {
    let mut passwords = BTreeMap::new();
    for (key, value) in table {
        let setting = format!("authorization.federation_passwords.{key}");
        let name = key.strip_suffix("_file").or_else(|| key.strip_suffix("_env")).unwrap_or(key);
        if name.is_empty() {
            return Err(invalid(setting, "name the federation execution before _file or _env"));
        }
        if passwords.insert(name.to_owned(), String::new()).is_some() {
            return Err(invalid(
                setting,
                format!("the federation execution {name} has more than one password"),
            ));
        }
        let password = if key.ends_with("_file") {
            if enabled { password_from_file(Path::new(value)) } else { Ok(String::new()) }
        } else if key.ends_with("_env") {
            if enabled { password_from_env(value) } else { Ok(String::new()) }
        } else {
            Ok(value.clone())
        };
        let password = password.map_err(|error| relabel(error, &setting))?;
        if enabled && password.is_empty() {
            return Err(invalid(setting, "the password is empty"));
        }
        passwords.insert(name.to_owned(), password);
    }
    Ok(passwords)
}

/// An error of a password source, said of the setting that named it.
fn relabel(error: SettingsError, setting: &str) -> SettingsError {
    match error {
        SettingsError::Invalid { message, .. } => invalid(setting, message),
        other => other,
    }
}

/// `name`: some text without control characters, at most [`MAX_SERVER_NAME`] characters.
fn server_name(name: String) -> Result<String, SettingsError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(invalid("name", "the name is empty: leave the key out for the default \"microrti\""));
    }
    if trimmed.chars().count() > MAX_SERVER_NAME || trimmed.chars().any(char::is_control) {
        return Err(invalid(
            "name",
            format!("give at most {MAX_SERVER_NAME} characters, without control characters"),
        ));
    }
    Ok(trimmed.to_owned())
}

fn password_from_env(variable: &str) -> Result<String, SettingsError> {
    let key = "authorization.password_env";
    match std::env::var(variable) {
        Ok(password) if password.is_empty() => {
            Err(invalid(key, format!("the environment variable {variable} is empty")))
        }
        Ok(password) => Ok(password),
        Err(std::env::VarError::NotPresent) => {
            Err(invalid(key, format!("the environment variable {variable} is not set")))
        }
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(invalid(key, format!("the environment variable {variable} does not hold Unicode text")))
        }
    }
}

fn password_from_file(file: &Path) -> Result<String, SettingsError> {
    let text = std::fs::read_to_string(file)
        .map_err(|error| SettingsError::Read { path: file.to_owned(), reason: error.to_string() })?;
    let password = text.trim_end_matches(['\r', '\n']);
    if password.is_empty() {
        return Err(invalid("authorization.password_file", format!("{} holds no password", file.display())));
    }
    Ok(password.to_owned())
}

/// The effective settings of an RTI server.
#[derive(Clone, Debug, PartialEq)]
pub struct ServerSettings {
    /// The addresses to listen on. Default: TCP on `0.0.0.0:15164`.
    pub listeners: Vec<ListenerSettings>,
    /// The certificate of the `tls` and `wss` listeners. Default: none.
    pub tls: TlsSettings,
    /// Connections of the `tls` and `wss` listeners, all together, that one address may have before their
    /// first message, TLS handshakes included; an IPv6 network of 64 bits counts as one address. One more
    /// is served at once, and the oldest of that address is dropped: none waits. Default 512
    /// ([`DEFAULT_TLS_HANDSHAKES_PER_ADDRESS`]).
    pub tls_handshakes_per_address: usize,
    /// The browser origins allowed to connect to the `ws` and `wss` listeners, as a browser sends them in
    /// `Origin` (`scheme://host[:port]`). A WebSocket handshake from a page of another origin is refused
    /// with `403 Forbidden`; one without `Origin` (a federate that is not a browser) is accepted. Empty by
    /// default: no web page may reach the RTI through the browser of a user.
    pub websocket_allowed_origins: Vec<String>,
    /// `RTI_TIMEOUT_HEART` (Table 31): a session whose federate was silent for this long becomes inactive
    /// and may be resumed. Default 180 s.
    pub rti_timeout_heart: Duration,
    /// `RTI_TIMEOUT_PURGE` (Table 31): a session inactive for this long is purged and its federate lost
    /// (4.1.6). Default 600 s.
    pub rti_timeout_purge: Duration,
    /// Largest message accepted from a federate, in bytes, header included. Default 64 MiB. A larger call
    /// is read to its end without being kept and refused with `RTIinternalError`; the session goes on.
    pub max_message_size: usize,
    /// Period of the engine tick. Default 100 ms.
    pub tick_period: Duration,
    /// Directory in which the service reports of a federate are logged while its Send Service Reports
    /// To File Switch is enabled (11.5.2), one file per federate. Created when the first log is opened.
    /// Default `microrti-service-reports` in the working directory.
    pub service_report_directory: PathBuf,
    /// Directory in which every federation save is written, one file per federation execution name and
    /// save label, and from which Request Federation Restore reads it, also after a restart of the RTI
    /// (4.1.2, [`crate::FileSnapshotStore`]). Created at the start of the RTI, which also checks that it
    /// can write in it. Default: none, the saves are kept in the memory of the process and are lost when
    /// it stops.
    pub save_directory: Option<PathBuf>,
    /// Which FOM modules and MIMs that federates name by URL (12.13.3.3 a) 1)) the RTI reads. Default:
    /// [`FomUrls::All`], every `file:`, `http:` and `https:` URL: restrict it when federates outside a
    /// trusted network can reach the RTI. A module named by a path without scheme is never read. Modules
    /// sent by content or as a Zip archive are not concerned.
    pub fom_urls: FomUrls,
    /// How long the FOM modules and MIMs one Create or Join Federation Execution names by URL may take,
    /// all of them together: the wait for a reader, the files, the connections and the downloads. Default
    /// 30 s ([`FomUrlReader::DEFAULT_TIMEOUT`]), at most an hour ([`FomUrlReader::MAX_TIMEOUT`]).
    pub fom_url_timeout: Duration,
    /// A PEM file of the certificates `https:` servers are verified against, instead of the trust store
    /// of the system (a network with a certificate authority of its own). Default: none.
    pub fom_url_root_certificates: Option<PathBuf>,
    /// What the MOM attribute `HLAfederateHost` (Table 19), which every federate may read, says of the
    /// federates. Default: [`HostNameSource::Addresses`], their addresses. An application may give a
    /// source of its own once the server runs ([`crate::RunningServer::set_federate_host_names`]).
    pub federate_host_names: HostNameSource,
    /// Verbosity of the log of the `microrti` binary. Default `info`.
    pub log_level: LogLevel,
    /// The settings of the engine, authorization included, with the password already fetched.
    pub engine: RtiConfig,
    /// The name of the server, shown by the administration API. Default `microrti`.
    pub name: String,
    /// The HTTP administration API. Default: off ([`AdminSettings::listen`] is `None`): no port is opened.
    pub admin: AdminSettings,
    /// Where each value came from. Not a setting: it takes no part in the comparison of settings.
    pub provenance: Provenance,
}

impl Default for ServerSettings {
    fn default() -> Self {
        ServerSettings {
            listeners: default_listeners(false),
            websocket_allowed_origins: Vec::new(),
            tls: TlsSettings::None,
            tls_handshakes_per_address: DEFAULT_TLS_HANDSHAKES_PER_ADDRESS,
            rti_timeout_heart: RTI_TIMEOUT_HEART,
            rti_timeout_purge: RTI_TIMEOUT_PURGE,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
            tick_period: DEFAULT_TICK_PERIOD,
            service_report_directory: PathBuf::from(DEFAULT_SERVICE_REPORT_DIRECTORY),
            save_directory: None,
            fom_urls: FomUrls::All,
            fom_url_timeout: FomUrlReader::DEFAULT_TIMEOUT,
            fom_url_root_certificates: None,
            federate_host_names: HostNameSource::default(),
            log_level: LogLevel::default(),
            engine: RtiConfig::default(),
            name: DEFAULT_SERVER_NAME.to_owned(),
            admin: AdminSettings::default(),
            provenance: Provenance::default(),
        }
    }
}

impl ServerSettings {
    /// The settings of a RID text without overrides.
    pub fn from_toml(text: &str) -> Result<ServerSettings, SettingsError> {
        Rid::from_toml(text)?.resolve()
    }

    /// The settings of an optional RID file with `overrides` (for example the command line) laid over it.
    ///
    /// [`ServerSettings::provenance`] tells which value came from the file and which from the overrides,
    /// which it reports as [`SettingSource::CommandLine`].
    pub fn load(file: Option<&Path>, overrides: Rid) -> Result<ServerSettings, SettingsError> {
        let mut rid = match file {
            Some(file) => Rid::from_file(file)?,
            None => Rid::default(),
        };
        let overridden: BTreeSet<&'static str> =
            overrides.present_keys().into_iter().map(|(key, _)| key).collect();
        rid.merge(overrides);
        rid.resolve_from(file, &overridden)
    }

    /// Default settings with one listener per given transport, each on the loopback interface with a
    /// port chosen by the system, and a self-signed certificate when a transport needs one. Meant for
    /// tests and for applications that host an RTI for their own use.
    pub fn loopback(transports: &[TransportKind]) -> ServerSettings {
        let listeners: Vec<ListenerSettings> =
            transports.iter().copied().map(ListenerSettings::loopback).collect();
        let secure = transports.iter().any(|transport| transport.is_secure());
        ServerSettings {
            listeners,
            tls: if secure { TlsSettings::SelfSigned } else { TlsSettings::None },
            ..ServerSettings::default()
        }
    }

    /// Checks everything that can be checked without binding the listeners and without creating anything:
    /// reads the certificate files, checks that the save directory, when it exists, is a directory, and
    /// the settings of the FOM modules named by URL ([`ServerSettings::fom_url_reader`]).
    pub fn validate(&self) -> Result<(), SettingsError> {
        if let Some(directory) = &self.save_directory
            && directory.exists()
            && !directory.is_dir()
        {
            return Err(invalid("save_directory", format!("{} is not a directory", directory.display())));
        }
        self.fom_url_reader()?;
        self.admin.validate(self.tls.is_configured(), &self.listeners)?;
        self.fedpro_config().map(|_| ())
    }

    /// The policy for FOM modules and MIMs named by URL that `fom_urls` gives: every URL, none, or the
    /// files of the directory, every symbolic link of its path resolved now. An error when the directory
    /// is empty, does not exist or is not a directory.
    pub fn fom_url_policy(&self) -> Result<FomUrlPolicy, SettingsError> {
        let directory = match &self.fom_urls {
            FomUrls::All => return Ok(FomUrlPolicy::unrestricted()),
            FomUrls::None => return Ok(FomUrlPolicy::refused()),
            FomUrls::Directory(directory) => directory,
        };
        if directory.as_os_str().is_empty() {
            return Err(invalid(
                "fom_url_directory",
                "the value is empty: name a directory, or leave the key out so that fom_urls decides",
            ));
        }
        FomUrlPolicy::directory(directory).map_err(|error| {
            invalid(
                "fom_url_directory",
                format!("{} is not a directory the RTI can use: {error}", directory.display()),
            )
        })
    }

    /// The reader of the FOM modules and MIMs named by URL these settings give: [`ServerSettings::fom_url_policy`],
    /// `fom_url_timeout` and the certificates of `fom_url_root_certificates`, read now. An error for a
    /// policy that cannot be used, a time that is not greater than zero, and a certificate file that
    /// cannot be read or holds no usable certificate.
    pub fn fom_url_reader(&self) -> Result<FomUrlReader, SettingsError> {
        check_fom_url_timeout(self.fom_url_timeout)?;
        let mut reader = FomUrlReader::new(self.fom_url_policy()?).with_timeout(self.fom_url_timeout);
        if let Some(file) = &self.fom_url_root_certificates {
            let pem = std::fs::read(file)
                .map_err(|error| SettingsError::Read { path: file.clone(), reason: error.to_string() })?;
            reader = reader.with_root_certificates(&pem).map_err(|error| {
                invalid("fom_url_root_certificates", format!("{}: {error}", file.display()))
            })?;
        }
        Ok(reader)
    }

    /// What the start of the RTI checks about `save_directory` beyond [`ServerSettings::validate`], found
    /// without creating anything ([`crate::FileSnapshotStore::check`]): the directory exists or can be
    /// created, and a file can be written in it. The answer holds for the user who runs the check.
    /// `microrti check-config` runs it.
    pub fn check_save_directory(&self) -> Result<(), SettingsError> {
        let Some(directory) = &self.save_directory else { return Ok(()) };
        crate::FileSnapshotStore::check(directory)
            .map_err(|error| invalid("save_directory", error.to_string()))
    }

    /// True when a listener accepts connections from other hosts than this one: an address that is not a
    /// loopback address, the unspecified one included.
    pub(crate) fn listens_beyond_loopback(&self) -> bool {
        self.listeners.iter().any(|listener| !listener.address.ip().is_loopback())
    }

    /// The settings of the Federate Protocol server, validated.
    pub(crate) fn fedpro_config(&self) -> Result<ServerConfig, SettingsError> {
        self.fedpro_config_and_tls().map(|(config, _)| config)
    }

    /// [`ServerSettings::fedpro_config`] and the certificate it gives the `tls` and `wss` listeners, read or
    /// generated once, which an `https` administration listener uses as well.
    pub(crate) fn fedpro_config_and_tls(&self) -> Result<(ServerConfig, Option<ServerTls>), SettingsError> {
        if self.listeners.is_empty() {
            return Err(invalid("listener", "the RTI needs at least one listener"));
        }
        let mut bound = BTreeSet::new();
        for listener in &self.listeners {
            if listener.address.port() != 0 && !bound.insert(listener.address) {
                return Err(invalid(
                    "listener",
                    format!("the address {} is used by more than one listener", listener.address),
                ));
            }
        }
        if let Some(listener) = self.listeners.iter().find(|listener| listener.transport.is_secure())
            && !self.tls.is_configured()
        {
            return Err(invalid(
                "listener",
                format!(
                    "the {} listener on {} needs a certificate: set tls_certificate_chain and \
                     tls_private_key, or tls_self_signed = true",
                    listener.transport, listener.address
                ),
            ));
        }
        for (key, value) in
            [("rti_timeout_heart", self.rti_timeout_heart), ("rti_timeout_purge", self.rti_timeout_purge)]
        {
            if value.is_zero() {
                return Err(invalid(key, "the time must be greater than zero"));
            }
        }
        for origin in &self.websocket_allowed_origins {
            check_origin("websocket_allowed_origins", origin)?;
        }
        if !(MIN_MESSAGE_SIZE..=MAX_MESSAGE_SIZE).contains(&self.max_message_size) {
            return Err(invalid(
                "max_message_size",
                format!(
                    "{} is out of range: {MIN_MESSAGE_SIZE} to {MAX_MESSAGE_SIZE} bytes",
                    self.max_message_size
                ),
            ));
        }
        if self.tls_handshakes_per_address == 0 {
            return Err(invalid(
                "tls_handshakes_per_address",
                "0 would let no federate in over TLS: give at least 1",
            ));
        }
        if self.tick_period < Duration::from_millis(1) || self.tick_period > Duration::from_secs(60) {
            return Err(invalid(
                "tick_period_ms",
                format!("{} ms is out of range: 1 to 60000", self.tick_period.as_millis()),
            ));
        }
        self.engine.validate().map_err(|error| invalid("authorization", error.to_string()))?;

        let admin_ip = self.admin.listen.map(|listen| listen.address.ip());
        let tls = self.tls.load(&self.listeners, admin_ip)?;
        let listeners = self
            .listeners
            .iter()
            .map(|listener| ListenerConfig {
                kind: listener.transport,
                addr: listener.address,
                tls: if listener.transport.is_secure() { tls.clone() } else { None },
                allowed_origins: self.websocket_allowed_origins.clone(),
            })
            .collect();
        let mut config = ServerConfig::new(listeners);
        config.rti_timeout_heart = self.rti_timeout_heart;
        config.rti_timeout_purge = self.rti_timeout_purge;
        config.max_message_size = self.max_message_size;
        config.tls_handshakes_per_address = self.tls_handshakes_per_address;
        Ok((config, tls))
    }
}

/// An allowed origin is what a browser sends in `Origin`: `scheme://host[:port]`, without a path or a
/// wildcard (`key` names the setting in the error).
pub(crate) fn check_origin(key: &str, origin: &str) -> Result<(), SettingsError> {
    let Some((scheme, host)) = origin.split_once("://") else {
        return Err(invalid(key, format!("`{origin}` is not an origin: write scheme://host[:port]")));
    };
    let valid_scheme = !scheme.is_empty()
        && scheme.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+-.".contains(&byte));
    let valid_host = !host.is_empty() && !host.contains(['/', '?', '#', ' ', '*']);
    if !valid_scheme || !valid_host || !origin.is_ascii() {
        return Err(invalid(
            key,
            format!("`{origin}` is not an origin: write scheme://host[:port], without a path or a wildcard"),
        ));
    }
    Ok(())
}

pub(crate) fn quoted(text: &str) -> String {
    toml::Value::String(text.to_owned()).to_string()
}

/// The effective settings in the syntax of the RID. The password is never shown.
impl fmt::Display for ServerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "name = {}", quoted(&self.name))?;
        writeln!(f, "log_level = {}", quoted(self.log_level.as_str()))?;
        writeln!(f, "tick_period_ms = {}", self.tick_period.as_millis())?;
        let reports = self.service_report_directory.display().to_string();
        writeln!(f, "service_report_directory = {}", quoted(&reports))?;
        match &self.save_directory {
            Some(directory) => writeln!(f, "save_directory = {}", quoted(&directory.display().to_string()))?,
            None => writeln!(
                f,
                "# no save_directory: federation saves are kept in memory, lost when the RTI stops"
            )?,
        }
        match &self.fom_urls {
            FomUrls::All => {
                writeln!(f, "fom_urls = \"all\"")?;
                writeln!(
                    f,
                    "# FOM modules and MIMs named by file:, http: or https: URL are read wherever they are: \
                     restrict with fom_urls = \"none\" or fom_url_directory"
                )?;
            }
            FomUrls::None => writeln!(f, "fom_urls = \"none\"")?,
            FomUrls::Directory(directory) => {
                writeln!(f, "fom_url_directory = {}", quoted(&directory.display().to_string()))?
            }
        }
        writeln!(f, "fom_url_timeout = {}", self.fom_url_timeout.as_secs_f64())?;
        match &self.fom_url_root_certificates {
            Some(file) => writeln!(f, "fom_url_root_certificates = {}", quoted(&file.display().to_string()))?,
            None => writeln!(
                f,
                "# no fom_url_root_certificates: https servers are verified against the trust store of the \
                 system"
            )?,
        }
        writeln!(f, "federate_host_names = {}", quoted(self.federate_host_names.as_str()))?;
        let origins: Vec<String> =
            self.websocket_allowed_origins.iter().map(|origin| quoted(origin)).collect();
        writeln!(f, "websocket_allowed_origins = [{}]", origins.join(", "))?;
        writeln!(f, "max_message_size = {}", self.max_message_size)?;
        writeln!(f, "rti_timeout_heart = {}", self.rti_timeout_heart.as_secs_f64())?;
        writeln!(f, "rti_timeout_purge = {}", self.rti_timeout_purge.as_secs_f64())?;
        match &self.tls {
            TlsSettings::None => writeln!(f, "# no TLS certificate")?,
            TlsSettings::PemFiles { certificate_chain, private_key } => {
                writeln!(f, "tls_certificate_chain = {}", quoted(&certificate_chain.display().to_string()))?;
                writeln!(f, "tls_private_key = {}", quoted(&private_key.display().to_string()))?;
            }
            TlsSettings::Pem(_) => writeln!(f, "# TLS certificate and private key held in memory")?,
            TlsSettings::SelfSigned => writeln!(f, "tls_self_signed = true")?,
        }
        writeln!(f, "tls_handshakes_per_address = {}", self.tls_handshakes_per_address)?;
        // Engine settings other than the authorization, which is shown without its password below.
        let mut engine = toml::Table::try_from(&self.engine).unwrap_or_default();
        engine.remove("authorization");
        if !engine.is_empty() {
            let text = toml::to_string(&engine).map_err(|_| fmt::Error)?;
            writeln!(f, "{}", text.trim_end())?;
        }
        for listener in &self.listeners {
            writeln!(f, "\n[[listener]]")?;
            writeln!(f, "transport = {}", quoted(listener.transport.scheme()))?;
            writeln!(f, "address = {}", quoted(&listener.address.to_string()))?;
        }
        let authorization = &self.engine.authorization;
        writeln!(f, "\n[authorization]")?;
        writeln!(f, "enabled = {}", authorization.enabled)?;
        writeln!(f, "authorizer = {}", quoted(&authorization.authorizer))?;
        if authorization.password.is_empty() {
            writeln!(f, "# no password")?;
        } else {
            writeln!(f, "# password: set (not shown)")?;
        }
        if !authorization.federation_passwords.is_empty() {
            let names: Vec<&str> = authorization.federation_passwords.keys().map(String::as_str).collect();
            writeln!(f, "# federation_passwords: set for {} (not shown)", names.join(", "))?;
        }
        self.admin.write_rid(f)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    /// A file in the system's temporary directory, removed on drop.
    struct TempFile(PathBuf);

    impl TempFile {
        fn new(name: &str, content: &str) -> TempFile {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("microrti-settings-{}-{unique}-{name}", std::process::id()));
            std::fs::write(&path, content).expect("write temporary file");
            TempFile(path)
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    fn certificate() -> (String, String) {
        let generated =
            rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).expect("certificate");
        (generated.cert.pem(), generated.signing_key.serialize_pem())
    }

    fn error_of(text: &str) -> SettingsError {
        match ServerSettings::from_toml(text) {
            Ok(settings) => panic!("accepted:\n{text}\nas {settings:?}"),
            Err(error) => error,
        }
    }

    fn assert_invalid(text: &str, expected_key: &str, fragment: &str) {
        match error_of(text) {
            SettingsError::Invalid { key, message } => {
                assert_eq!(key, expected_key, "{text}: {message}");
                assert!(message.contains(fragment), "{text}: `{message}` lacks `{fragment}`");
            }
            other => panic!("{text}: unexpected {other:?}"),
        }
    }

    #[test]
    fn the_tls_handshakes_of_one_address_are_bounded_by_the_rid() {
        let default = ServerSettings::default();
        assert_eq!(default.tls_handshakes_per_address, 512);
        assert_eq!(default.fedpro_config().unwrap().tls_handshakes_per_address, 512);
        let settings = ServerSettings::from_toml("tls_handshakes_per_address = 20").unwrap();
        assert_eq!(settings.fedpro_config().unwrap().tls_handshakes_per_address, 20);
        assert_eq!(settings.provenance.source("tls_handshakes_per_address"), SettingSource::Rid);
        assert_eq!(ServerSettings::from_toml(&settings.to_string()), Ok(settings));
        assert_invalid("tls_handshakes_per_address = 0", "tls_handshakes_per_address", "at least 1");
    }

    #[test]
    fn federate_host_names_are_addresses_unless_the_rid_says_otherwise() {
        assert_eq!(ServerSettings::default().federate_host_names, HostNameSource::Addresses);
        for (value, source) in [
            ("addresses", HostNameSource::Addresses),
            ("local", HostNameSource::Local),
            ("DNS", HostNameSource::Dns),
        ] {
            let settings = ServerSettings::from_toml(&format!("federate_host_names = \"{value}\"")).unwrap();
            assert_eq!(settings.federate_host_names, source);
            assert_eq!(settings.provenance.source("federate_host_names"), SettingSource::Rid);
            assert_eq!(ServerSettings::from_toml(&settings.to_string()), Ok(settings));
        }
        assert_invalid("federate_host_names = \"names\"", "federate_host_names", "`names` is not accepted");
        assert_invalid("federate_host_names = \"\"", "federate_host_names", "is not accepted");
    }

    #[test]
    fn an_empty_rid_gives_the_defaults_of_the_standard() {
        let settings = ServerSettings::from_toml("").unwrap();
        assert_eq!(settings, ServerSettings::default());
        assert_eq!(settings.listeners, [ListenerSettings::parse("tcp", "0.0.0.0:15164").unwrap()]);
        assert_eq!(settings.rti_timeout_heart, Duration::from_secs(180));
        assert_eq!(settings.rti_timeout_purge, Duration::from_secs(600));
        assert_eq!(settings.tick_period, Duration::from_millis(100));
        assert_eq!(settings.max_message_size, 64 * 1024 * 1024);
        assert_eq!(settings.log_level, LogLevel::Info);
        assert_eq!(settings.save_directory, None, "federation saves stay in memory by default");
        assert!(!settings.engine.authorization.enabled);
        assert_eq!(settings.engine.authorization.authorizer, "HLAauthorizer");
        let config = settings.fedpro_config().unwrap();
        assert_eq!(config.rti_timeout_heart, Duration::from_secs(180));
        assert_eq!(config.listeners.len(), 1);
    }

    #[test]
    fn websocket_listeners_take_the_allowed_browser_origins() {
        assert!(ServerSettings::default().websocket_allowed_origins.is_empty(), "no web page by default");
        let text = r#"
            websocket_allowed_origins = ["https://console.example:8443", "http://localhost:3000"]

            [[listener]]
            transport = "ws"
            address = "127.0.0.1:0"

            [[listener]]
            transport = "tcp"
            address = "127.0.0.1:0"
        "#;
        let settings = ServerSettings::from_toml(text).unwrap();
        let origins = ["https://console.example:8443", "http://localhost:3000"];
        assert_eq!(settings.websocket_allowed_origins, origins);
        let config = settings.fedpro_config().unwrap();
        assert!(config.listeners.iter().all(|listener| listener.allowed_origins == origins));
        // The effective settings read back the same.
        let shown = settings.to_string();
        assert!(
            shown.contains(
                r#"websocket_allowed_origins = ["https://console.example:8443", "http://localhost:3000"]"#
            ),
            "{shown}"
        );
        assert_eq!(ServerSettings::from_toml(&shown).unwrap().websocket_allowed_origins, origins);

        for (wrong, fragment) in [
            ("*", "not an origin"),
            ("https://*.example", "without a path or a wildcard"),
            ("https://console.example/app", "without a path or a wildcard"),
            ("console.example", "write scheme://host[:port]"),
        ] {
            let text = format!("websocket_allowed_origins = [{}]", quoted(wrong));
            assert_invalid(&text, "websocket_allowed_origins", fragment);
        }
    }

    #[test]
    fn a_full_rid_is_read() {
        let text = r#"
            log_level = "debug"
            tick_period_ms = 20
            save_directory = "/var/lib/microrti/saves"
            max_message_size = 1048576
            RTI_TIMEOUT_HEART = 30
            rti_timeout_purge = 90.5
            tls_self_signed = true

            [[listener]]
            transport = "tcp"
            address = "127.0.0.1:4000"

            [[listener]]
            transport = "WSS"
            address = "[::1]"

            [[listener]]
            transport = "ws"
            address = "localhost:8080"

            [authorization]
            enabled = true
            password = "s3cret"
        "#;
        let settings = ServerSettings::from_toml(text).unwrap();
        assert_eq!(settings.log_level, LogLevel::Debug);
        assert_eq!(settings.tick_period, Duration::from_millis(20));
        assert_eq!(settings.save_directory, Some(PathBuf::from("/var/lib/microrti/saves")));
        assert_eq!(settings.max_message_size, 1 << 20);
        assert_eq!(settings.rti_timeout_heart, Duration::from_secs(30));
        assert_eq!(settings.rti_timeout_purge, Duration::from_millis(90_500));
        assert_eq!(settings.tls, TlsSettings::SelfSigned);
        let urls: Vec<String> = settings.listeners.iter().map(ListenerSettings::url).collect();
        assert_eq!(urls, ["tcp://127.0.0.1:4000", "wss://[::1]:443", "ws://127.0.0.1:8080"]);
        assert!(settings.engine.authorization.enabled);
        assert_eq!(settings.engine.authorization.password, "s3cret");

        let config = settings.fedpro_config().unwrap();
        assert!(config.listeners[0].tls.is_none() && config.listeners[2].tls.is_none());
        assert!(config.listeners[1].tls.is_some(), "the generated certificate serves the wss listener");
        assert_eq!(config.max_message_size, 1 << 20);

        let shown = settings.to_string();
        assert!(!shown.contains("s3cret"), "{shown}");
        assert!(shown.contains("# password: set (not shown)"), "{shown}");
        assert!(shown.contains("save_directory = \"/var/lib/microrti/saves\"\n"), "{shown}");
        assert!(!format!("{settings:?}").contains("s3cret"));
    }

    #[test]
    fn the_printed_settings_are_a_rid_with_the_same_meaning() {
        let (certificate, key) = certificate();
        let chain_file = TempFile::new("chain.pem", &certificate);
        let key_file = TempFile::new("key.pem", &key);
        let mut settings = ServerSettings::loopback(&[TransportKind::Tcp, TransportKind::Tls]);
        settings.tls = TlsSettings::PemFiles {
            certificate_chain: chain_file.0.clone(),
            private_key: key_file.0.clone(),
        };
        settings.rti_timeout_heart = Duration::from_millis(1500);
        settings.log_level = LogLevel::Trace;
        settings.save_directory = Some(PathBuf::from("saves \"quoted\" here"));
        settings.validate().unwrap();
        assert_eq!(ServerSettings::from_toml(&settings.to_string()).unwrap(), settings);
        let shown = ServerSettings::default().to_string();
        assert!(shown.contains("# no save_directory: federation saves are kept in memory"), "{shown}");
        assert_eq!(ServerSettings::from_toml(&shown).unwrap(), ServerSettings::default());
    }

    #[test]
    fn tls_listener_is_added_by_default_when_a_certificate_is_configured() {
        let (certificate, key) = certificate();
        let chain_file = TempFile::new("chain.pem", &certificate);
        let key_file = TempFile::new("key.pem", &key);
        let text = format!(
            "tls_certificate_chain = {}\ntls_private_key = {}\n",
            quoted(&chain_file.0.display().to_string()),
            quoted(&key_file.0.display().to_string())
        );
        let settings = ServerSettings::from_toml(&text).unwrap();
        let urls: Vec<String> = settings.listeners.iter().map(ListenerSettings::url).collect();
        assert_eq!(urls, ["tcp://0.0.0.0:15164", "tls://0.0.0.0:15165"]);

        // The files must hold what their setting says.
        let swapped = format!(
            "tls_certificate_chain = {}\ntls_private_key = {}\n",
            quoted(&key_file.0.display().to_string()),
            quoted(&chain_file.0.display().to_string())
        );
        assert_invalid(&swapped, "tls_certificate_chain", "holds no PEM certificate");
        let no_key = format!(
            "tls_certificate_chain = {0}\ntls_private_key = {0}\n",
            quoted(&chain_file.0.display().to_string())
        );
        assert_invalid(&no_key, "tls_private_key", "holds no PEM private key");
        let missing =
            "tls_certificate_chain = \"/nonexistent/chain.pem\"\ntls_private_key = \"/nonexistent/k\"";
        assert!(matches!(error_of(missing), SettingsError::Read { path, .. } if path.ends_with("chain.pem")));
    }

    #[test]
    fn relative_paths_of_a_rid_file_are_relative_to_its_directory() {
        // On Windows a path without a drive is not absolute.
        let absolute = if cfg!(windows) { "C:/abs/key.pem" } else { "/abs/key.pem" };
        let rid = TempFile::new(
            "rid.toml",
            &format!(
                "tls_certificate_chain = \"certs/chain.pem\"\ntls_private_key = \"{absolute}\"\n\
                 save_directory = \"saves\"\nfom_url_directory = \"foms\"\n\
                 fom_url_root_certificates = \"ca.pem\"\n\
                 [authorization]\npassword_file = \"password.txt\"\n"
            ),
        );
        let directory = rid.0.parent().unwrap();
        let parsed = Rid::from_file(&rid.0).unwrap();
        assert_eq!(parsed.tls_certificate_chain, Some(directory.join("certs/chain.pem")));
        assert_eq!(parsed.tls_private_key, Some(PathBuf::from(absolute)));
        assert_eq!(parsed.save_directory, Some(directory.join("saves")));
        assert_eq!(parsed.fom_url_directory, Some(directory.join("foms")));
        assert_eq!(parsed.fom_url_root_certificates, Some(directory.join("ca.pem")));
        assert_eq!(parsed.authorization.password_file, Some(directory.join("password.txt")));
        let unreadable = Rid::from_file(Path::new("/nonexistent/microrti.toml")).unwrap_err();
        assert!(unreadable.to_string().starts_with("cannot read /nonexistent/microrti.toml: "));
    }

    #[test]
    fn invalid_settings_are_explained() {
        assert_invalid("tick_period = 5", "tick_period", "unknown setting (known: ");
        assert_invalid("[authorization]\npasswrd = \"x\"", "authorization.passwrd", "password_env");
        assert_invalid("listener = []", "listener", "at least one listener");
        assert_invalid(
            "[[listener]]\ntransport = \"udp\"\naddress = \"0.0.0.0\"",
            "listener.transport",
            "tcp, tls, ws or wss",
        );
        assert_invalid(
            "[[listener]]\ntransport = \"tcp\"\naddress = \"rti.example:15164\"",
            "listener.address",
            "not a bind address",
        );
        assert_invalid(
            "[[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:99999\"",
            "listener.address",
            "not a bind address",
        );
        assert_invalid(
            "[[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:9\"\n\
             [[listener]]\ntransport = \"ws\"\naddress = \"127.0.0.1:9\"",
            "listener",
            "more than one listener",
        );
        assert_invalid(
            "[[listener]]\ntransport = \"tls\"\naddress = \"127.0.0.1:0\"",
            "listener",
            "needs a certificate",
        );
        assert_invalid("rti_timeout_heart = 0", "rti_timeout_heart", "greater than zero");
        assert_invalid("rti_timeout_purge = -3", "rti_timeout_purge", "greater than zero");
        assert_invalid("rti_timeout_purge = 1e300", "rti_timeout_purge", "too long");
        assert_invalid("max_message_size = 100", "max_message_size", "out of range");
        assert_invalid("max_message_size = 5000000000", "max_message_size", "out of range");
        assert_invalid("tick_period_ms = 0", "tick_period_ms", "out of range");
        assert_invalid("tick_period_ms = 60001", "tick_period_ms", "out of range");
        assert_invalid("log_level = \"loud\"", "log_level", "error, warn, info, debug or trace");
        // A save directory that is a file; one that does not exist yet is created at the start.
        let file = TempFile::new("not-a-directory", "");
        let text = format!("save_directory = {}", quoted(&file.0.display().to_string()));
        assert_invalid(&text, "save_directory", "is not a directory");
        let missing = "save_directory = \"/nonexistent/microrti/saves\"";
        assert_eq!(
            ServerSettings::from_toml(missing).unwrap().save_directory,
            Some(PathBuf::from("/nonexistent/microrti/saves")),
            "checking the settings creates nothing"
        );
        assert!(!Path::new("/nonexistent/microrti").exists());
        assert_invalid("tls_certificate_chain = \"a.pem\"", "tls_private_key", "missing");
        assert_invalid("tls_private_key = \"a.pem\"", "tls_certificate_chain", "missing");
        assert_invalid(
            "tls_self_signed = true\ntls_certificate_chain = \"a\"\ntls_private_key = \"b\"",
            "tls_self_signed",
            "choose one",
        );
        assert_invalid("[authorization]\nenabled = true", "authorization", "password");
        assert_invalid(
            "[authorization]\nenabled = true\nauthorizer = \"Kerberos\"\npassword = \"x\"",
            "authorization",
            "Kerberos",
        );
        assert_invalid(
            "[authorization]\npassword = \"x\"\npassword_env = \"Y\"",
            "authorization.password",
            "more than once",
        );
    }

    #[test]
    fn syntax_and_type_errors_name_the_place() {
        for text in [
            "tick_period_ms = \"fast\"",
            "rti_timeout_heart = true",
            "log_level = info",
            "[[listener]]\ntransport = \"tcp\"",
            "[[listener]]\ntransport = \"tcp\"\naddress = \"0.0.0.0\"\nport = 1",
            "rti_timeout_heart = 1\nRTI_TIMEOUT_HEART = 2",
            "[authorization]\nenabled = \"yes\"",
        ] {
            match error_of(text) {
                SettingsError::Syntax { origin, message } => {
                    assert_eq!(origin, "RID");
                    assert!(message.contains("line "), "{text}: {message}");
                }
                other => panic!("{text}: unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn a_string_written_without_quotes_gets_a_hint() {
        for (text, hint) in [
            // TOML reads these as a float, a boolean or nothing at all.
            ("log_level = info", "log_level = \"info\""),
            ("log_level = trace", "log_level = \"trace\""),
            ("log_level = debug  # verbose", "log_level = \"debug\""),
            ("log_level = inf", "log_level = \"inf\""),
            ("[[listener]]\ntransport = tcp\naddress = \"0.0.0.0\"", "transport = \"tcp\""),
            ("[[listener]]\ntransport = \"tcp\"\naddress = 0.0.0.0", "address = \"0.0.0.0\""),
            ("tls_private_key = key.pem", "tls_private_key = \"key.pem\""),
            ("save_directory = saves", "save_directory = \"saves\""),
            // The keys of the engine too.
            ("[authorization]\nauthorizer = HLAauthorizer", "authorizer = \"HLAauthorizer\""),
            ("[authorization]\npassword = 1234", "password = \"...\""),
            ("authorization.password_env = SECRET", "password_env = \"SECRET\""),
        ] {
            match error_of(text) {
                SettingsError::Syntax { message, .. } => {
                    assert!(message.contains("line "), "{text}: {message}");
                    assert!(
                        message.contains(&format!("takes a string, written in quotes: {hint}")),
                        "{message}"
                    );
                }
                other => panic!("{text}: unexpected {other:?}"),
            }
        }
        // No hint where quotes would not help.
        for text in [
            "tick_period_ms = fast",
            "tick_period_ms = \"fast\"",
            "rti_timeout_heart = true",
            "[[listener]\ntransport = \"tcp\"",
            "[authorization]\nenabled = yes",
            "log_level = [\"info\"]",
        ] {
            match error_of(text) {
                SettingsError::Syntax { message, .. } => {
                    assert!(!message.contains("hint"), "{text}: {message}")
                }
                other => panic!("{text}: unexpected {other:?}"),
            }
        }
    }

    #[test]
    fn a_syntax_error_never_repeats_a_secret() {
        // The parser shows the line of the error; when that line gives the password, only the position
        // and the description are left, and the hint does not repeat the value either.
        for (text, secret, position, description, hint) in [
            (
                "[authorization]\nenabled = true\npassword = s3cr3t-Value",
                "s3cr3t-Value",
                "line 3, column 12",
                "string values must be quoted",
                true,
            ),
            (
                "[authorization]\npassword = 987654",
                "987654",
                "line 2, column 12",
                "a value of another type, expected a string",
                true,
            ),
            (
                "authorization.password = s3cr3t-Value # from the vault",
                "s3cr3t-Value",
                "line 1, column 26",
                "string values must be quoted",
                true,
            ),
            (
                "authorization = { enabled = \"yes\", password = \"s3cr3t-Value\" }",
                "s3cr3t-Value",
                "line 1, column 29",
                "a value of another type, expected a boolean",
                false,
            ),
            (
                "[authorization]\npassword = \"one\"\npassword = \"s3cr3t-Value\"",
                "s3cr3t-Value",
                "line 3, column 1",
                "duplicate key",
                false,
            ),
            (
                "[authorization]\n'password' = \"s3cr3t-Value",
                "s3cr3t-Value",
                "line 2, column ",
                "invalid basic string",
                false,
            ),
        ] {
            let SettingsError::Syntax { message, .. } = error_of(text) else { panic!("{text}") };
            assert!(!message.contains(secret), "{text}: {message}");
            assert!(message.contains(&format!("TOML parse error at {position}")), "{text}: {message}");
            assert!(message.contains(description), "{text}: {message}");
            assert!(message.contains("the line is not shown, since it holds a secret"), "{text}: {message}");
            assert_eq!(
                message.contains("hint: `password` takes a string, written in quotes: password = \"...\""),
                hint,
                "{text}: {message}"
            );
        }
        // The other keys, those that say where the password is included, keep the line and the value.
        for (text, line) in [
            ("log_level = info", "1 | log_level = info"),
            ("[authorization]\npassword_env = MY_VARIABLE", "2 | password_env = MY_VARIABLE"),
            ("[authorization]\npassword_file = secret.txt", "2 | password_file = secret.txt"),
            ("tls_private_key = rti-key.pem", "1 | tls_private_key = rti-key.pem"),
        ] {
            let SettingsError::Syntax { message, .. } = error_of(text) else { panic!("{text}") };
            assert!(message.contains(line), "{text}: {message}");
            assert!(!message.contains("not shown"), "{text}: {message}");
        }
    }

    #[test]
    fn the_password_can_live_outside_the_rid() {
        // From a file: the line end is not part of the password.
        let file = TempFile::new("password", "from a file\r\n");
        let text = format!(
            "[authorization]\nenabled = true\npassword_file = {}",
            quoted(&file.0.display().to_string())
        );
        assert_eq!(ServerSettings::from_toml(&text).unwrap().engine.authorization.password, "from a file");
        let empty = TempFile::new("empty-password", "\n");
        let text = format!(
            "[authorization]\nenabled = true\npassword_file = {}",
            quoted(&empty.0.display().to_string())
        );
        assert_invalid(&text, "authorization.password_file", "holds no password");
        let missing = "[authorization]\nenabled = true\npassword_file = \"/nonexistent/password\"";
        assert!(matches!(error_of(missing), SettingsError::Read { .. }));

        // From the environment: PATH is set in every test environment.
        let path = std::env::var("PATH").expect("PATH");
        let settings =
            ServerSettings::from_toml("[authorization]\nenabled = true\npassword_env = \"PATH\"").unwrap();
        assert_eq!(settings.engine.authorization.password, path);
        assert_invalid(
            "[authorization]\nenabled = true\npassword_env = \"MICRORTI_TEST_VARIABLE_THAT_IS_NOT_SET\"",
            "authorization.password_env",
            "is not set",
        );

        // Without authorization the password is not fetched at all.
        let disabled = "[authorization]\npassword_env = \"MICRORTI_TEST_VARIABLE_THAT_IS_NOT_SET\"";
        assert!(ServerSettings::from_toml(disabled).unwrap().engine.authorization.password.is_empty());
    }

    #[test]
    fn overrides_replace_what_the_file_says() {
        // On Windows a path without a drive is not absolute.
        let saves = if cfg!(windows) { "C:/from/the/file" } else { "/from/the/file" };
        let rid = TempFile::new(
            "base.toml",
            &format!(
                "log_level = \"warn\"\nrti_timeout_heart = 20\nsave_directory = \"{saves}\"\n\
                 [[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:1\"\n\
                 [authorization]\nenabled = true\npassword = \"from the file\"\n"
            ),
        );
        let unchanged = ServerSettings::load(Some(&rid.0), Rid::default()).unwrap();
        assert_eq!(unchanged.log_level, LogLevel::Warn);
        assert_eq!(unchanged.save_directory, Some(PathBuf::from(saves)));
        assert_eq!(unchanged.engine.authorization.password, "from the file");

        let password = TempFile::new("override-password", "from the command line\n");
        let overrides = Rid {
            listeners: Some(vec![
                RidListener::from_url("ws://127.0.0.1:0/"),
                RidListener::from_url("[::1]:7"),
            ]),
            rti_timeout_purge: Some(2.5),
            save_directory: Some(PathBuf::from("/from/the/command/line")),
            log_level: Some("trace".to_owned()),
            authorization: RidAuthorization {
                password_file: Some(password.0.clone()),
                ..RidAuthorization::default()
            },
            ..Rid::default()
        };
        let settings = ServerSettings::load(Some(&rid.0), overrides).unwrap();
        let urls: Vec<String> = settings.listeners.iter().map(ListenerSettings::url).collect();
        assert_eq!(urls, ["ws://127.0.0.1:0", "tcp://[::1]:7"]);
        assert_eq!(settings.rti_timeout_heart, Duration::from_secs(20), "kept from the file");
        assert_eq!(settings.rti_timeout_purge, Duration::from_millis(2500));
        assert_eq!(settings.log_level, LogLevel::Trace);
        assert_eq!(settings.save_directory, Some(PathBuf::from("/from/the/command/line")));
        assert!(settings.engine.authorization.enabled);
        assert_eq!(settings.engine.authorization.password, "from the command line");

        let disabled = Rid {
            authorization: RidAuthorization { enabled: Some(false), ..RidAuthorization::default() },
            ..Rid::default()
        };
        assert!(!ServerSettings::load(Some(&rid.0), disabled).unwrap().engine.authorization.enabled);
        assert_eq!(ServerSettings::load(None, Rid::default()).unwrap(), ServerSettings::default());

        // A certificate source given as override replaces the other kind named by the file.
        let files =
            TempFile::new("files.toml", "tls_certificate_chain = \"a.pem\"\ntls_private_key = \"b.pem\"\n");
        let self_signed = Rid { tls_self_signed: Some(true), ..Rid::default() };
        let settings = ServerSettings::load(Some(&files.0), self_signed).unwrap();
        assert_eq!(settings.tls, TlsSettings::SelfSigned);
        assert_eq!(settings.listeners.len(), 2, "TCP and, with a certificate, TLS");
        let generated = TempFile::new("generated.toml", "tls_self_signed = true\n");
        let from_files = Rid {
            tls_certificate_chain: Some("/nonexistent/chain.pem".into()),
            tls_private_key: Some("/nonexistent/key.pem".into()),
            ..Rid::default()
        };
        let error = ServerSettings::load(Some(&generated.0), from_files).unwrap_err();
        assert!(matches!(error, SettingsError::Read { .. }), "the files are used, and missing: {error}");
    }

    #[test]
    fn modules_named_by_url_are_read_unless_the_operator_restricts_them() {
        let all = ServerSettings::default();
        assert_eq!(all.fom_urls, FomUrls::All);
        assert_eq!(all.fom_url_policy(), Ok(FomUrlPolicy::unrestricted()));
        let shown = all.to_string();
        assert!(
            shown
                .contains("\nfom_urls = \"all\"\n# FOM modules and MIMs named by file:, http: or https: URL")
        );
        assert!(shown.contains("\nfom_url_timeout = 30\n# no fom_url_root_certificates: https servers"));
        assert_eq!(ServerSettings::from_toml(&shown).unwrap(), all);
        assert_eq!(ServerSettings::from_toml("fom_urls = \"all\"").unwrap(), all);

        for text in ["fom_urls = \"none\"", "fom_urls = \" None \""] {
            let none = ServerSettings::from_toml(text).unwrap();
            assert_eq!(none.fom_urls, FomUrls::None);
            assert_eq!(none.fom_url_policy(), Ok(FomUrlPolicy::refused()));
            assert!(none.to_string().contains("\nfom_urls = \"none\"\nfom_url_timeout = 30\n"));
            assert_eq!(ServerSettings::from_toml(&none.to_string()).unwrap(), none);
        }
        assert_invalid("fom_urls = \"some\"", "fom_urls", "`some` is not accepted: all");
        let unquoted = error_of("fom_urls = none").to_string();
        assert!(unquoted.contains("written in quotes: fom_urls = \"none\""), "{unquoted}");

        let manifest = env!("CARGO_MANIFEST_DIR");
        let settings =
            ServerSettings::from_toml(&format!("fom_url_directory = {}", quoted(manifest))).unwrap();
        assert_eq!(settings.fom_urls, FomUrls::Directory(PathBuf::from(manifest)));
        let canonical = std::fs::canonicalize(manifest).unwrap();
        let policy = settings.fom_url_policy().unwrap();
        // The resolved directory, without the prefix `\\?\` of a resolved path on Windows.
        let directory = policy.directory_path().unwrap();
        assert_eq!(std::fs::canonicalize(directory).unwrap(), canonical);
        #[cfg(not(windows))]
        assert_eq!(directory, canonical);
        let shown = settings.to_string();
        assert!(shown.contains(&format!("\nfom_url_directory = {}\n", quoted(manifest))), "{shown}");
        assert!(!shown.contains("fom_urls"), "{shown}");
        assert_eq!(ServerSettings::from_toml(&shown).unwrap(), settings);
        // The two keys exclude each other.
        for value in ["all", "none"] {
            let both = format!("fom_urls = \"{value}\"\nfom_url_directory = {}", quoted(manifest));
            assert_invalid(&both, "fom_urls", "cannot be combined with fom_url_directory");
        }

        // The command line replaces the setting of the file, whichever key each uses.
        let rid = TempFile::new("urls.toml", &format!("fom_url_directory = {}\n", quoted(manifest)));
        let source = format!("{manifest}/src");
        let overrides = Rid { fom_url_directory: Some(PathBuf::from(&source)), ..Rid::default() };
        let settings = ServerSettings::load(Some(&rid.0), overrides).unwrap();
        assert_eq!(settings.fom_urls, FomUrls::Directory(PathBuf::from(&source)));
        let overrides = Rid { fom_urls: Some("none".into()), ..Rid::default() };
        assert_eq!(ServerSettings::load(Some(&rid.0), overrides).unwrap().fom_urls, FomUrls::None);
        let closed = TempFile::new("closed.toml", "fom_urls = \"none\"\n");
        let overrides = Rid { fom_url_directory: Some(PathBuf::from(&source)), ..Rid::default() };
        let settings = ServerSettings::load(Some(&closed.0), overrides).unwrap();
        assert_eq!(settings.fom_urls, FomUrls::Directory(PathBuf::from(&source)));

        // The directory must exist and be one.
        let missing = format!("fom_url_directory = {}", quoted(&format!("{manifest}/no-such-directory")));
        assert_invalid(&missing, "fom_url_directory", "is not a directory the RTI can use");
        let file = format!("fom_url_directory = {}", quoted(&format!("{manifest}/Cargo.toml")));
        assert_invalid(&file, "fom_url_directory", "not a directory");
        // Empty: refused, also in a RID file, where it is not made the directory of the file.
        assert_invalid("fom_url_directory = \"\"", "fom_url_directory", "the value is empty");
        let empty = TempFile::new("empty.toml", "fom_url_directory = \"\"\n");
        assert_eq!(Rid::from_file(&empty.0).unwrap().fom_url_directory, Some(PathBuf::new()));
        match ServerSettings::load(Some(&empty.0), Rid::default()) {
            Err(SettingsError::Invalid { key, message }) => {
                assert_eq!(key, "fom_url_directory");
                assert!(message.starts_with("the value is empty"), "{message}");
            }
            other => panic!("an empty fom_url_directory in a RID file: {other:?}"),
        }
        let unquoted = error_of("fom_url_directory = foms").to_string();
        assert!(unquoted.contains("written in quotes: fom_url_directory = \"foms\""), "{unquoted}");
    }

    #[test]
    fn the_time_limit_and_the_certificates_of_modules_named_by_url() {
        let settings = ServerSettings::from_toml("fom_url_timeout = 2.5").unwrap();
        assert_eq!(settings.fom_url_timeout, Duration::from_millis(2500));
        assert_eq!(settings.fom_url_reader().unwrap().timeout(), Duration::from_millis(2500));
        assert!(settings.to_string().contains("\nfom_url_timeout = 2.5\n"));
        for bad in ["0", "-1", "nan", "inf"] {
            assert_invalid(&format!("fom_url_timeout = {bad}"), "fom_url_timeout", "greater than zero");
        }
        // At most an hour: never a time the clock of the HTTP client cannot add.
        assert_eq!(
            ServerSettings::from_toml("fom_url_timeout = 3600").unwrap().fom_url_timeout.as_secs(),
            3600
        );
        for beyond in ["3600.5", "1.8e19"] {
            let text = format!("fom_url_timeout = {beyond}");
            assert_invalid(&text, "fom_url_timeout", "beyond the limit of 3600 seconds");
        }
        let long = ServerSettings { fom_url_timeout: Duration::MAX, ..ServerSettings::default() };
        assert!(long.validate().is_err());
        let zero = ServerSettings { fom_url_timeout: Duration::ZERO, ..ServerSettings::default() };
        assert_eq!(zero.validate(), Err(invalid("fom_url_timeout", "the time must be greater than zero")));
        assert!(!ServerSettings::default().fom_url_reader().unwrap().has_root_certificates());

        let generated = rcgen::generate_simple_self_signed(vec!["localhost".to_owned()]).unwrap();
        let anchor = TempFile::new("anchor.pem", &generated.cert.pem());
        let text = format!("fom_url_root_certificates = {}", quoted(&anchor.0.display().to_string()));
        let settings = ServerSettings::from_toml(&text).unwrap();
        assert_eq!(settings.fom_url_root_certificates, Some(anchor.0.clone()));
        assert!(settings.fom_url_reader().unwrap().has_root_certificates());
        assert!(settings.to_string().contains(&format!("\n{text}\n")));
        assert_eq!(ServerSettings::from_toml(&settings.to_string()).unwrap(), settings);

        let missing = error_of("fom_url_root_certificates = \"/nonexistent/ca.pem\"");
        assert!(matches!(missing, SettingsError::Read { path, .. } if path.ends_with("ca.pem")));
        let key = TempFile::new("key.pem", &generated.signing_key.serialize_pem());
        let text = format!("fom_url_root_certificates = {}", quoted(&key.0.display().to_string()));
        assert_invalid(&text, "fom_url_root_certificates", "no PEM certificate");
    }

    #[test]
    fn listeners_beyond_the_loopback_interface() {
        assert!(ServerSettings::default().listens_beyond_loopback(), "0.0.0.0 by default");
        let loopback = ServerSettings::loopback(&[TransportKind::Tcp, TransportKind::WebSocket]);
        assert!(!loopback.listens_beyond_loopback());
        for address in ["192.0.2.1:0", "[::]:0", "0.0.0.0:0"] {
            let mut settings = loopback.clone();
            settings.listeners.push(ListenerSettings::parse("tcp", address).unwrap());
            assert!(settings.listens_beyond_loopback(), "{address}");
        }
        let mut settings = loopback;
        settings.listeners.push(ListenerSettings::parse("tcp", "[::1]:0").unwrap());
        assert!(!settings.listens_beyond_loopback());
    }

    #[test]
    fn loopback_settings_are_valid() {
        let all = [
            TransportKind::Tcp,
            TransportKind::Tls,
            TransportKind::WebSocket,
            TransportKind::WebSocketSecure,
        ];
        let settings = ServerSettings::loopback(&all);
        assert_eq!(settings.tls, TlsSettings::SelfSigned);
        let config = settings.fedpro_config().unwrap();
        assert_eq!(config.listeners.len(), 4);
        assert!(config.listeners.iter().all(|listener| listener.kind.is_secure() == listener.tls.is_some()));
        assert_eq!(ServerSettings::loopback(&[TransportKind::Tcp]).tls, TlsSettings::None);
        assert_eq!(ListenerSettings::loopback(TransportKind::Tcp).to_string(), "tcp://127.0.0.1:0");
    }

    #[test]
    fn the_administration_api_is_off_by_default_and_the_name_is_microrti() {
        let settings = ServerSettings::from_toml("").unwrap();
        assert_eq!(settings.name, "microrti");
        assert_eq!(settings.admin, AdminSettings::default());
        assert_eq!(settings.admin.listen, None, "no port is opened without [admin]");
        assert_eq!(settings.admin.event_log_capacity, 10_000);
        assert_eq!(settings.admin.last_values, 100_000);
        assert_eq!(settings.admin.event_log_files_to_keep, 10);
        assert_eq!(settings.admin.event_log_max_file_size_mb, 100);
        assert_eq!(settings.admin.trace_directory, PathBuf::from("traces"));
        assert!(settings.admin.page);
        assert_eq!(ServerSettings::loopback(&[TransportKind::Tcp]).admin.listen, None);
    }

    #[test]
    fn the_admin_table_is_read() {
        let reader = TempFile::new("reader.token", "  reader-secret-1\n");
        let admin = TempFile::new("admin.token", "admin-secret-2\r\n");
        let text = format!(
            "name = \"Lunch RTI\"\n[admin]\nlisten = \"http://127.0.0.1:0\"\nreader_token_file = {}\n\
             admin_token_file = {}\nallowed_origins = [\"https://console.example:8443\"]\nlast_values = 0\n\
             event_log_capacity = 5\nevent_log_directory = \"/var/log/microrti\"\nevent_log_files_to_keep = 3\n\
             event_log_max_file_size_mb = 2\ntrace_directory = \"/var/trace\"\npage = false\n",
            quoted(&reader.0.display().to_string()),
            quoted(&admin.0.display().to_string()),
        );
        let settings = ServerSettings::from_toml(&text).unwrap();
        assert_eq!(settings.name, "Lunch RTI");
        let admin_settings = &settings.admin;
        assert_eq!(admin_settings.listen, Some(AdminListen::parse("127.0.0.1:0").unwrap()));
        assert_eq!(admin_settings.reader_token.as_ref().map(AdminToken::secret), Some("reader-secret-1"));
        assert_eq!(admin_settings.admin_token.as_ref().map(AdminToken::secret), Some("admin-secret-2"));
        assert_eq!(
            admin_settings.reader_token.as_ref().unwrap().origin(),
            &TokenOrigin::File(reader.0.clone())
        );
        assert_eq!(admin_settings.allowed_origins, ["https://console.example:8443"]);
        assert_eq!(admin_settings.last_values, 0);
        assert_eq!(admin_settings.event_log_capacity, 5);
        assert_eq!(admin_settings.event_log_directory, Some(PathBuf::from("/var/log/microrti")));
        assert_eq!(admin_settings.event_log_files_to_keep, 3);
        assert_eq!(admin_settings.event_log_max_file_size_mb, 2);
        assert_eq!(admin_settings.trace_directory, PathBuf::from("/var/trace"));
        assert!(!admin_settings.page);
        // The tokens are never shown, only where they come from.
        let shown = settings.to_string();
        let debug = format!("{settings:?}");
        for secret in ["reader-secret-1", "admin-secret-2"] {
            assert!(!shown.contains(secret) && !debug.contains(secret), "{shown}\n{debug}");
        }
        assert!(
            shown.contains("\n[admin]\nlisten = \"http://127.0.0.1:0\"\nreader_token_file = "),
            "{shown}"
        );
        // The printed settings are a RID with the same meaning, tokens read again from their files.
        assert_eq!(ServerSettings::from_toml(&shown).unwrap(), settings);
        // An empty directory means no event files.
        let none = ServerSettings::from_toml("[admin]\nevent_log_directory = \"\"").unwrap();
        assert_eq!(none.admin.event_log_directory, None);
        // Without a listener, the token sources are not read at all.
        let unread = ServerSettings::from_toml("[admin]\nadmin_token_file = \"/nonexistent/token\"").unwrap();
        assert_eq!(unread.admin.admin_token, None);
    }

    #[test]
    fn a_listener_of_this_host_without_a_token_gets_one_at_the_start() {
        let token = TempFile::new("configured.token", "configured-token");
        let token = quoted(&token.0.display().to_string());
        let settings = |text: &str| ServerSettings::from_toml(&format!("[admin]\n{text}")).unwrap();
        for (text, generates) in [
            ("", false),
            ("listen = \"127.0.0.1:0\"", true),
            ("listen = \"[::1]:0\"", true),
            (&format!("listen = \"127.0.0.1:0\"\nadmin_token_file = {token}"), false),
            (&format!("listen = \"127.0.0.1:0\"\nreader_token_file = {token}"), false),
            (&format!("listen = \"192.0.2.1:0\"\nreader_token_file = {token}"), false),
        ] {
            let settings = settings(text);
            assert_eq!(settings.admin.generates_token(), generates, "{text}");
            let shown = settings.to_string();
            assert_eq!(
                shown.contains("the RTI generates an admin token at each start"),
                generates,
                "{shown}"
            );
            // Checking the settings generates nothing.
            assert_eq!(settings.admin.admin_token.is_some(), text.contains("admin_token_file"));
        }
        let mut generated = settings("listen = \"127.0.0.1:0\"");
        let token = AdminToken::generate().unwrap();
        assert_eq!(token.origin(), &TokenOrigin::Generated);
        generated.admin.admin_token = Some(token.clone());
        let shown = format!("{generated}{generated:?}");
        assert!(shown.contains("# admin token: generated (not shown)"), "{shown}");
        assert!(!shown.contains(token.secret()), "{shown}");
    }

    #[test]
    fn tokens_in_clear_on_the_network_are_pointed_out() {
        let token = TempFile::new("clear.token", "clear-token");
        for (listen, clear) in [
            ("http://192.0.2.1:0", true),
            ("http://0.0.0.0:0", true),
            ("http://[::]:0", true),
            ("https://192.0.2.1:0", false),
            ("http://127.0.0.1:0", false),
            ("http://[::1]:0", false),
        ] {
            let settings = ServerSettings::from_toml(&format!(
                "tls_self_signed = true\n[admin]\nlisten = \"{listen}\"\nadmin_token_file = {}",
                quoted(&token.0.display().to_string())
            ))
            .unwrap();
            assert_eq!(settings.admin.listen.unwrap().sends_tokens_in_clear(), clear, "{listen}");
            let shown = settings.to_string();
            assert_eq!(shown.contains("the tokens travel in clear, use https://"), clear, "{shown}");
            assert_eq!(ServerSettings::from_toml(&shown).unwrap(), settings);
        }
    }

    #[test]
    fn the_admin_listener_address_forms() {
        let parse = |text: &str| AdminListen::parse(text).map(|listen| listen.url());
        assert_eq!(parse("127.0.0.1:15170").unwrap(), "http://127.0.0.1:15170");
        assert_eq!(parse("http://127.0.0.1").unwrap(), "http://127.0.0.1:15170");
        assert_eq!(parse("HTTPS://0.0.0.0:8443/").unwrap(), "https://0.0.0.0:8443");
        assert_eq!(parse("https://[::1]").unwrap(), "https://[::1]:15170");
        assert_eq!(parse("[::1]:9").unwrap(), "http://[::1]:9");
        assert_eq!(parse("::1").unwrap(), "http://[::1]:15170");
        assert_eq!(parse("localhost:0").unwrap(), "http://127.0.0.1:0");
        assert_eq!(AdminListen::parse("https://[::1]:1").unwrap().transport(), "admin-tls");
        assert_eq!(AdminListen::loopback().transport(), "admin");
        for wrong in ["ftp://127.0.0.1", "rti.example:15170", "127.0.0.1:99999", ""] {
            match AdminListen::parse(wrong) {
                Err(SettingsError::Invalid { key, .. }) => assert_eq!(key, "admin.listen", "{wrong}"),
                other => panic!("{wrong}: {other:?}"),
            }
        }
    }

    #[test]
    fn invalid_admin_settings_are_explained() {
        let token = TempFile::new("token", "secret-token");
        let token_text = quoted(&token.0.display().to_string());
        assert_invalid("[admin]\nlisen = \"127.0.0.1\"", "admin.lisen", "unknown setting (known: listen");
        assert_invalid("[admin]\nlisten = \"0.0.0.0:15170\"", "admin.listen", "needs a token");
        assert_invalid("[admin]\nlisten = \"192.0.2.1:15170\"", "admin.listen", "needs a token");
        assert_invalid("[admin]\nlisten = \"https://127.0.0.1:0\"", "admin.listen", "needs a certificate");
        assert_invalid(
            "[admin]\nlisten = \"127.0.0.1:4000\"\n[[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:4000\"",
            "admin.listen",
            "Federate Protocol listener",
        );
        assert_invalid(
            &format!(
                "[admin]\nlisten = \"127.0.0.1:0\"\nreader_token_file = {token_text}\nadmin_token_file = {token_text}"
            ),
            "admin.reader_token_file",
            "the same",
        );
        assert_invalid(
            &format!(
                "[admin]\nlisten = \"127.0.0.1:0\"\nadmin_token_file = {token_text}\nadmin_token_env = \"X\""
            ),
            "admin.admin_token_file",
            "more than once",
        );
        assert_invalid(
            "[admin]\nlisten = \"127.0.0.1:0\"\nadmin_token_env = \"MICRORTI_UNSET_VARIABLE_FOR_TESTS\"",
            "admin.admin_token_file",
            "is not set",
        );
        let empty = TempFile::new("empty-token", "\n");
        assert_invalid(
            &format!(
                "[admin]\nlisten = \"127.0.0.1:0\"\nreader_token_file = {}",
                quoted(&empty.0.display().to_string())
            ),
            "admin.reader_token_file",
            "holds no token",
        );
        let spaced = TempFile::new("spaced-token", "two words");
        assert_invalid(
            &format!(
                "[admin]\nlisten = \"127.0.0.1:0\"\nreader_token_file = {}",
                quoted(&spaced.0.display().to_string())
            ),
            "admin.reader_token_file",
            "visible ASCII",
        );
        assert_invalid("[admin]\nallowed_origins = [\"*\"]", "admin.allowed_origins", "not an origin");
        assert_invalid(
            "[admin]\nallowed_origins = [\"https://a.example/path\"]",
            "admin.allowed_origins",
            "without a path",
        );
        assert_invalid("[admin]\nevent_log_capacity = 1000001", "admin.event_log_capacity", "out of range");
        assert_invalid(
            "[admin]\nevent_log_files_to_keep = 0",
            "admin.event_log_files_to_keep",
            "at least one",
        );
        assert_invalid(
            "[admin]\nevent_log_max_file_size_mb = 0",
            "admin.event_log_max_file_size_mb",
            "out of range",
        );
        assert_invalid("[admin]\ntrace_directory = \"\"", "admin.trace_directory", "empty");
        let file = TempFile::new("events-not-a-directory", "");
        assert_invalid(
            &format!("[admin]\nevent_log_directory = {}", quoted(&file.0.display().to_string())),
            "admin.event_log_directory",
            "not a directory",
        );
        assert_invalid("name = \"  \"", "name", "empty");
        assert_invalid(&format!("name = \"{}\"", "x".repeat(129)), "name", "at most 128");
        // A token makes a listener other hosts reach acceptable; https with a certificate too.
        let open = format!(
            "tls_self_signed = true\n[admin]\nlisten = \"https://0.0.0.0:0\"\nadmin_token_file = {token_text}"
        );
        let settings = ServerSettings::from_toml(&open).unwrap();
        assert!(settings.admin.listen.unwrap().https);
        let (_, tls) = settings.fedpro_config_and_tls().unwrap();
        assert!(tls.is_some(), "the https listener has the certificate of the tls listeners");
        // A string written without quotes in [admin] gets the hint.
        match error_of("[admin]\nlisten = 127.0.0.1") {
            SettingsError::Syntax { message, .. } => {
                assert!(message.contains("hint: `listen` takes a string"), "{message}")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_provenance_of_every_setting_is_kept() {
        let token = TempFile::new("provenance-token", "the-token");
        let rid = TempFile::new(
            "provenance.toml",
            &format!(
                "log_level = \"warn\"\nrti_timeout_heart = 20\n[authorization]\nenabled = true\npassword = \"p\"\n\
                 [admin]\nlisten = \"127.0.0.1:0\"\nadmin_token_file = {}\n",
                quoted(&token.0.display().to_string())
            ),
        );
        let overrides = Rid {
            rti_timeout_heart: Some(30.0),
            admin: RidAdmin { event_log_capacity: Some(7), ..RidAdmin::default() },
            ..Rid::default()
        };
        let settings = ServerSettings::load(Some(&rid.0), overrides).unwrap();
        let provenance = &settings.provenance;
        assert_eq!(provenance.rid_file(), Some(rid.0.as_path()));
        assert_eq!(provenance.source("log_level"), SettingSource::Rid);
        assert_eq!(provenance.source("rti_timeout_heart"), SettingSource::CommandLine);
        assert_eq!(provenance.source("rti_timeout_purge"), SettingSource::Default);
        assert_eq!(provenance.source("authorization.enabled"), SettingSource::Rid);
        assert_eq!(provenance.source("authorization.password"), SettingSource::Rid);
        assert_eq!(provenance.source("admin.listen"), SettingSource::Rid);
        assert_eq!(provenance.source("admin.admin_token"), SettingSource::Rid);
        assert_eq!(provenance.source("admin.event_log_capacity"), SettingSource::CommandLine);
        assert_eq!(provenance.source("admin.reader_token"), SettingSource::Default);
        // A secret taken from the environment has the environment as its source.
        let from_environment = Rid {
            authorization: RidAuthorization {
                password_env: Some("UNUSED".to_owned()),
                ..RidAuthorization::default()
            },
            ..Rid::default()
        };
        let settings = ServerSettings::load(None, from_environment).unwrap();
        assert_eq!(settings.provenance.source("authorization.password"), SettingSource::Environment);
        assert_eq!(settings.provenance.rid_file(), None);
        // A RID text given in code.
        let settings = ServerSettings::from_toml("name = \"x\"").unwrap();
        assert_eq!(settings.provenance.source("name"), SettingSource::Rid);
        assert_eq!(settings.provenance.source("log_level"), SettingSource::Default);
        // Provenance is not part of the comparison.
        assert_eq!(ServerSettings::from_toml("log_level = \"info\"").unwrap(), ServerSettings::default());
    }

    #[test]
    fn federations_may_have_passwords_of_their_own() {
        let file = TempFile::new("dinner.password", "dinner-secret\n");
        let rid = TempFile::new(
            "federation-passwords.toml",
            &format!(
                "[authorization]\nenabled = true\npassword = \"global-secret\"\n\
                 [authorization.federation_passwords]\nLunch = \"lunch-secret\"\nDinner_file = {}\n",
                quoted(&file.0.file_name().unwrap().to_string_lossy())
            ),
        );
        let settings = ServerSettings::load(Some(&rid.0), Rid::default()).unwrap();
        let passwords = &settings.engine.authorization.federation_passwords;
        assert_eq!(passwords.get("Lunch").map(String::as_str), Some("lunch-secret"));
        assert_eq!(passwords.get("Dinner").map(String::as_str), Some("dinner-secret"), "relative to the RID");
        assert_eq!(settings.provenance.source("authorization.federation_passwords"), SettingSource::Rid);
        let shown = settings.to_string();
        let debug = format!("{settings:?}");
        for secret in ["lunch-secret", "dinner-secret", "global-secret"] {
            assert!(!shown.contains(secret) && !debug.contains(secret), "{shown}\n{debug}");
        }
        assert!(shown.contains("# federation_passwords: set for Dinner, Lunch (not shown)"), "{shown}");
        assert_invalid(
            "[authorization]\nenabled = true\npassword = \"x\"\n[authorization.federation_passwords]\nLunch_env = \"MICRORTI_UNSET_VARIABLE_FOR_TESTS\"",
            "authorization.federation_passwords.Lunch_env",
            "is not set",
        );
        assert_invalid(
            "[authorization]\nenabled = true\npassword = \"x\"\n[authorization.federation_passwords]\nLunch = \"\"",
            "authorization.federation_passwords.Lunch",
            "empty",
        );
        assert_invalid(
            "[authorization]\nenabled = true\npassword = \"x\"\n[authorization.federation_passwords]\nLunch = \"a\"\nLunch_file = \"b\"",
            "authorization.federation_passwords.Lunch_file",
            "",
        );
        // Without authorization the sources are not read.
        let off =
            ServerSettings::from_toml("[authorization.federation_passwords]\nLunch_file = \"/nonexistent\"")
                .unwrap();
        assert!(off.engine.authorization.federation_passwords.contains_key("Lunch"));
        // A syntax error in the table never repeats a password.
        match error_of("[authorization.federation_passwords]\nLunch = lunch-secret") {
            SettingsError::Syntax { message, .. } => assert!(!message.contains("lunch-secret"), "{message}"),
            other => panic!("{other:?}"),
        }
    }
}
