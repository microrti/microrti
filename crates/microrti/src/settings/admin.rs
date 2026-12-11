//! The `[admin]` table of the RID: the HTTP administration API of the server, off by default.
//!
//! [`RidAdmin`] is the table as written, [`AdminSettings`] the effective settings. The tokens are read
//! from their file or environment variable when the RID is resolved, only when the listener is on, and
//! are never shown: neither by `Debug` nor in the effective settings printed by `microrti check-config`.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};

use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;

use super::{ListenerSettings, SettingsError, invalid, quoted};

/// Port of the administration listener when `listen` names none.
pub const DEFAULT_ADMIN_PORT: u16 = 15170;

/// Default of `last_values`: attribute values kept by the last-value cache.
pub const DEFAULT_LAST_VALUES: usize = 100_000;

/// Default of `event_log_capacity`: events kept in memory.
pub const DEFAULT_EVENT_LOG_CAPACITY: usize = 10_000;

/// Default of `event_log_files_to_keep`.
pub const DEFAULT_EVENT_LOG_FILES_TO_KEEP: usize = 10;

/// Default of `event_log_max_file_size_mb`.
pub const DEFAULT_EVENT_LOG_MAX_FILE_SIZE_MB: u64 = 100;

/// Default of `trace_directory`, relative to the working directory.
pub const DEFAULT_TRACE_DIRECTORY: &str = "traces";

/// Random octets of a token the server generates, written as twice as many hexadecimal digits.
const GENERATED_TOKEN_OCTETS: usize = 32;

/// Largest accepted `event_log_capacity`.
pub const MAX_EVENT_LOG_CAPACITY: usize = 1_000_000;

/// Largest accepted `last_values`.
pub const MAX_LAST_VALUES: usize = 100_000_000;

/// The keys of the `[admin]` table.
pub(super) const ADMIN_KEYS: [&str; 13] = [
    "listen",
    "reader_token_file",
    "reader_token_env",
    "admin_token_file",
    "admin_token_env",
    "allowed_origins",
    "last_values",
    "event_log_capacity",
    "event_log_directory",
    "event_log_files_to_keep",
    "event_log_max_file_size_mb",
    "trace_directory",
    "page",
];

/// The keys of the `[admin]` table that take a string.
pub(super) const ADMIN_STRING_KEYS: [&str; 7] = [
    "listen",
    "reader_token_file",
    "reader_token_env",
    "admin_token_file",
    "admin_token_env",
    "event_log_directory",
    "trace_directory",
];

/// Where the administration API listens: an address, and plain HTTP or HTTPS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AdminListen {
    /// Address to bind; port 0 lets the system choose.
    pub address: SocketAddr,
    /// HTTPS with the certificate of the `tls` and `wss` listeners, rather than plain HTTP.
    pub https: bool,
}

impl AdminListen {
    /// Plain HTTP on this address.
    pub const fn http(address: SocketAddr) -> Self {
        AdminListen { address, https: false }
    }

    /// HTTPS on this address.
    pub const fn https(address: SocketAddr) -> Self {
        AdminListen { address, https: true }
    }

    /// Plain HTTP on the loopback interface with a port chosen by the system.
    pub const fn loopback() -> Self {
        AdminListen::http(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))
    }

    /// Parses `http://IP[:PORT]`, `https://IP[:PORT]` or a bare `IP[:PORT]` (plain HTTP). An IPv6 address
    /// is written in brackets when a port follows; `localhost` stands for `127.0.0.1`; a missing port is
    /// [`DEFAULT_ADMIN_PORT`].
    pub fn parse(text: &str) -> Result<Self, SettingsError> {
        let trimmed = text.trim();
        let (https, rest) = match trimmed.split_once("://") {
            Some((scheme, rest)) => match scheme.to_ascii_lowercase().as_str() {
                "http" => (false, rest),
                "https" => (true, rest),
                other => {
                    return Err(invalid(
                        "admin.listen",
                        format!("`{other}` is not a scheme of the administration API (http or https)"),
                    ));
                }
            },
            None => (false, trimmed),
        };
        let rest = rest.trim_end_matches('/');
        let listener = ListenerSettings::parse("tcp", rest).map_err(|_| {
            invalid(
                "admin.listen",
                format!(
                    "`{trimmed}` is not an address to listen on; write http://IP:PORT or https://IP:PORT, for \
                     example http://127.0.0.1:{DEFAULT_ADMIN_PORT}"
                ),
            )
        })?;
        let mut address = listener.address;
        // A missing port: ListenerSettings gave the port of the Federate Protocol over TCP.
        if !has_port(rest) {
            address.set_port(DEFAULT_ADMIN_PORT);
        }
        Ok(AdminListen { address, https })
    }

    /// `http` or `https`.
    pub const fn scheme(&self) -> &'static str {
        if self.https { "https" } else { "http" }
    }

    /// The transport name under which the listener is reported: `admin` or `admin-tls`.
    pub const fn transport(&self) -> &'static str {
        if self.https { "admin-tls" } else { "admin" }
    }

    /// True when the tokens of the callers cross the network in clear: plain HTTP on an address other hosts
    /// can reach.
    pub fn sends_tokens_in_clear(&self) -> bool {
        !self.https && !self.address.ip().is_loopback()
    }

    /// The URL form, `http://127.0.0.1:15170`.
    pub fn url(&self) -> String {
        format!("{}://{}", self.scheme(), self.address)
    }
}

impl fmt::Display for AdminListen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.url())
    }
}

/// True when an address text, without its scheme, ends with a port.
fn has_port(text: &str) -> bool {
    let text = text.trim();
    if let Some(rest) = text.strip_prefix('[') {
        return rest.split_once(']').is_some_and(|(_, after)| after.starts_with(':'));
    }
    // An IPv6 address without brackets has several colons and no port.
    text.matches(':').count() == 1
}

/// Where a token comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TokenOrigin {
    /// A file; the line end at its end and the white space around the token are not part of it.
    File(PathBuf),
    /// An environment variable of the server process.
    Environment(String),
    /// Given in code ([`AdminToken::new`]).
    Code,
    /// Drawn at random ([`AdminToken::generate`]), as the server does at each start when the settings give
    /// no token.
    Generated,
}

/// A bearer token of the administration API. The secret is never shown, and compared in constant time.
#[derive(Clone, PartialEq, Eq)]
pub struct AdminToken {
    secret: String,
    origin: TokenOrigin,
}

impl fmt::Debug for AdminToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminToken").field("origin", &self.origin).field("secret", &"<redacted>").finish()
    }
}

impl AdminToken {
    /// A token given in code. Fails when it is empty or holds a character an HTTP header cannot carry:
    /// only the visible ASCII characters are accepted.
    pub fn new(secret: impl Into<String>) -> Result<AdminToken, SettingsError> {
        let secret = secret.into();
        check_token("admin token", &secret)?;
        Ok(AdminToken { secret, origin: TokenOrigin::Code })
    }

    /// A new token: 256 random bits in hexadecimal. Fails only when the system provides no random bytes.
    pub fn generate() -> Result<AdminToken, SettingsError> {
        let mut octets = [0; GENERATED_TOKEN_OCTETS];
        SystemRandom::new()
            .fill(&mut octets)
            .map_err(|_| invalid("admin token", "the system provides no random bytes to generate one"))?;
        let secret = octets.iter().map(|octet| format!("{octet:02x}")).collect();
        Ok(AdminToken { secret, origin: TokenOrigin::Generated })
    }

    /// Reads a token from a file; `key` names the setting in the errors.
    pub fn from_file(key: &str, file: &Path) -> Result<AdminToken, SettingsError> {
        let text = std::fs::read_to_string(file)
            .map_err(|error| SettingsError::Read { path: file.to_owned(), reason: error.to_string() })?;
        let secret = text.trim().to_owned();
        if secret.is_empty() {
            return Err(invalid(key, format!("{} holds no token", file.display())));
        }
        check_token(key, &secret)?;
        Ok(AdminToken { secret, origin: TokenOrigin::File(file.to_owned()) })
    }

    /// Reads a token from an environment variable; `key` names the setting in the errors.
    pub fn from_env(key: &str, variable: &str) -> Result<AdminToken, SettingsError> {
        let secret = match std::env::var(variable) {
            Ok(value) => value.trim().to_owned(),
            Err(std::env::VarError::NotPresent) => {
                return Err(invalid(key, format!("the environment variable {variable} is not set")));
            }
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err(invalid(key, format!("the environment variable {variable} does not hold text")));
            }
        };
        if secret.is_empty() {
            return Err(invalid(key, format!("the environment variable {variable} is empty")));
        }
        check_token(key, &secret)?;
        Ok(AdminToken { secret, origin: TokenOrigin::Environment(variable.to_owned()) })
    }

    /// Where the token comes from.
    pub fn origin(&self) -> &TokenOrigin {
        &self.origin
    }

    /// The secret itself: what a client sends as `Authorization: Bearer <secret>`. Keep it out of logs.
    pub fn secret(&self) -> &str {
        &self.secret
    }
}

/// A token travels in an `Authorization` header: visible ASCII only. The message never repeats it.
fn check_token(key: &str, secret: &str) -> Result<(), SettingsError> {
    if secret.is_empty() {
        return Err(invalid(key, "the token is empty"));
    }
    if !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(invalid(
            key,
            "the token holds a character an HTTP header cannot carry: use visible ASCII characters only",
        ));
    }
    Ok(())
}

/// The `[admin]` table of the RID, as written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RidAdmin {
    /// `http://IP:PORT`, `https://IP:PORT` or a bare `IP:PORT`. Without it, the API is off.
    pub listen: Option<String>,
    /// File that holds the reader token.
    pub reader_token_file: Option<PathBuf>,
    /// Environment variable that holds the reader token.
    pub reader_token_env: Option<String>,
    /// File that holds the admin token.
    pub admin_token_file: Option<PathBuf>,
    /// Environment variable that holds the admin token.
    pub admin_token_env: Option<String>,
    /// Browser origins allowed to call the API.
    pub allowed_origins: Option<Vec<String>>,
    /// Attribute values kept by the last-value cache (0: no cache).
    pub last_values: Option<u64>,
    /// Events kept in memory.
    pub event_log_capacity: Option<u64>,
    /// Directory of the event files; empty: no files.
    pub event_log_directory: Option<PathBuf>,
    /// Event files kept.
    pub event_log_files_to_keep: Option<u64>,
    /// Size of an event file, in mebibytes, beyond which the next one is started.
    pub event_log_max_file_size_mb: Option<u64>,
    /// Directory of the trace files.
    pub trace_directory: Option<PathBuf>,
    /// Serve the administration page.
    pub page: Option<bool>,
}

impl RidAdmin {
    /// True when a reader token source is named.
    fn names_reader_token(&self) -> bool {
        self.reader_token_file.is_some() || self.reader_token_env.is_some()
    }

    fn names_admin_token(&self) -> bool {
        self.admin_token_file.is_some() || self.admin_token_env.is_some()
    }

    /// Anchors the relative paths of a RID file to its directory.
    pub(super) fn anchor(&mut self, directory: &Path) {
        let anchor = |file: &mut Option<PathBuf>| {
            if let Some(file) = file
                && file.is_relative()
                && !file.as_os_str().is_empty()
            {
                *file = directory.join(&*file);
            }
        };
        anchor(&mut self.reader_token_file);
        anchor(&mut self.admin_token_file);
        anchor(&mut self.event_log_directory);
        anchor(&mut self.trace_directory);
    }

    /// Lays `overrides` over this table. A token source in `overrides` replaces both sources of the same
    /// token here.
    pub(super) fn merge(&mut self, overrides: RidAdmin) {
        fn take<T>(target: &mut Option<T>, value: Option<T>) {
            if value.is_some() {
                *target = value;
            }
        }
        let (reader, admin) = (overrides.names_reader_token(), overrides.names_admin_token());
        take(&mut self.listen, overrides.listen);
        if reader {
            self.reader_token_file = overrides.reader_token_file;
            self.reader_token_env = overrides.reader_token_env;
        }
        if admin {
            self.admin_token_file = overrides.admin_token_file;
            self.admin_token_env = overrides.admin_token_env;
        }
        take(&mut self.allowed_origins, overrides.allowed_origins);
        take(&mut self.last_values, overrides.last_values);
        take(&mut self.event_log_capacity, overrides.event_log_capacity);
        take(&mut self.event_log_directory, overrides.event_log_directory);
        take(&mut self.event_log_files_to_keep, overrides.event_log_files_to_keep);
        take(&mut self.event_log_max_file_size_mb, overrides.event_log_max_file_size_mb);
        take(&mut self.trace_directory, overrides.trace_directory);
        take(&mut self.page, overrides.page);
    }

    /// The keys this table sets, as `admin.<key>`, with `true` for a secret read from the environment.
    /// The two sources of a token are reported as the token itself (`admin.reader_token`).
    pub(super) fn present_keys(&self, keys: &mut Vec<(&'static str, bool)>) {
        let mut note = |key: &'static str, present: bool| {
            if present {
                keys.push((key, false));
            }
        };
        note("admin.listen", self.listen.is_some());
        note("admin.allowed_origins", self.allowed_origins.is_some());
        note("admin.last_values", self.last_values.is_some());
        note("admin.event_log_capacity", self.event_log_capacity.is_some());
        note("admin.event_log_directory", self.event_log_directory.is_some());
        note("admin.event_log_files_to_keep", self.event_log_files_to_keep.is_some());
        note("admin.event_log_max_file_size_mb", self.event_log_max_file_size_mb.is_some());
        note("admin.trace_directory", self.trace_directory.is_some());
        note("admin.page", self.page.is_some());
        if self.names_reader_token() {
            keys.push(("admin.reader_token", self.reader_token_env.is_some()));
        }
        if self.names_admin_token() {
            keys.push(("admin.admin_token", self.admin_token_env.is_some()));
        }
    }

    /// The effective settings: defaults filled in, tokens read when the listener is on.
    pub(super) fn resolve(self) -> Result<AdminSettings, SettingsError> {
        let listen = self.listen.as_deref().map(AdminListen::parse).transpose()?;
        let token = |key: &str, file: Option<PathBuf>, env: Option<String>| match (file, env) {
            (Some(_), Some(_)) => Err(invalid(
                key,
                "the token is given more than once: use only one of the _file and _env forms",
            )),
            // Read only when it is going to be used.
            _ if listen.is_none() => Ok(None),
            (Some(file), None) => AdminToken::from_file(key, &file).map(Some),
            (None, Some(variable)) => AdminToken::from_env(key, &variable).map(Some),
            (None, None) => Ok(None),
        };
        let reader_token = token("admin.reader_token_file", self.reader_token_file, self.reader_token_env)?;
        let admin_token = token("admin.admin_token_file", self.admin_token_file, self.admin_token_env)?;
        let count = |key: &str, value: Option<u64>, default: usize| match value {
            Some(value) => usize::try_from(value).map_err(|_| invalid(key, format!("{value} is too large"))),
            None => Ok(default),
        };
        Ok(AdminSettings {
            listen,
            reader_token,
            admin_token,
            allowed_origins: self.allowed_origins.unwrap_or_default(),
            last_values: count("admin.last_values", self.last_values, DEFAULT_LAST_VALUES)?,
            event_log_capacity: count(
                "admin.event_log_capacity",
                self.event_log_capacity,
                DEFAULT_EVENT_LOG_CAPACITY,
            )?,
            event_log_directory: self
                .event_log_directory
                .filter(|directory| !directory.as_os_str().is_empty()),
            event_log_files_to_keep: count(
                "admin.event_log_files_to_keep",
                self.event_log_files_to_keep,
                DEFAULT_EVENT_LOG_FILES_TO_KEEP,
            )?,
            event_log_max_file_size_mb: self
                .event_log_max_file_size_mb
                .unwrap_or(DEFAULT_EVENT_LOG_MAX_FILE_SIZE_MB),
            trace_directory: self.trace_directory.unwrap_or_else(|| PathBuf::from(DEFAULT_TRACE_DIRECTORY)),
            page: self.page.unwrap_or(true),
        })
    }
}

/// The effective settings of the administration API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdminSettings {
    /// Where the API listens. Default: nowhere, the API is off and costs nothing.
    pub listen: Option<AdminListen>,
    /// The token of the role `reader`: every `GET` and every stream. Default: none.
    pub reader_token: Option<AdminToken>,
    /// The token of the role `admin`: everything, actions included. Default: none.
    ///
    /// Without any token, the listener must be on a loopback address; the server then generates an admin
    /// token at each start and leaves it in a file that only its user can read
    /// ([`crate::RunningServer::admin_token_file`]).
    pub admin_token: Option<AdminToken>,
    /// Browser origins (`scheme://host[:port]`) allowed to call the API; a request with another
    /// `Origin` header is refused, unless it is the one of the API itself. Requests without `Origin` pass.
    /// A listener on a loopback address also answers to their hosts (a reverse proxy in front of it).
    /// Default: none.
    pub allowed_origins: Vec<String>,
    /// Attribute values kept by the last-value cache, 0 for no cache. Default 100000.
    pub last_values: usize,
    /// Events kept in memory. Default 10000.
    pub event_log_capacity: usize,
    /// Directory where every event is also written as one JSON line, with rotation. Default: none.
    pub event_log_directory: Option<PathBuf>,
    /// Event files kept in that directory; the oldest beyond are deleted. Default 10.
    pub event_log_files_to_keep: usize,
    /// Size of an event file, in mebibytes, beyond which the next one is started. Default 100.
    pub event_log_max_file_size_mb: u64,
    /// Where trace files are written: the API may name this directory or one inside it, no other. Default
    /// `traces` in the working directory.
    pub trace_directory: PathBuf,
    /// Serve the administration page, at the root of the listener. Default: true.
    pub page: bool,
}

impl Default for AdminSettings {
    fn default() -> Self {
        AdminSettings {
            listen: None,
            reader_token: None,
            admin_token: None,
            allowed_origins: Vec::new(),
            last_values: DEFAULT_LAST_VALUES,
            event_log_capacity: DEFAULT_EVENT_LOG_CAPACITY,
            event_log_directory: None,
            event_log_files_to_keep: DEFAULT_EVENT_LOG_FILES_TO_KEEP,
            event_log_max_file_size_mb: DEFAULT_EVENT_LOG_MAX_FILE_SIZE_MB,
            trace_directory: PathBuf::from(DEFAULT_TRACE_DIRECTORY),
            page: true,
        }
    }
}

impl AdminSettings {
    /// True when a token is configured, of either role.
    pub fn has_tokens(&self) -> bool {
        self.reader_token.is_some() || self.admin_token.is_some()
    }

    /// True when the server will generate the admin token at its start: the API is on, on a loopback
    /// address, and no token is configured.
    pub fn generates_token(&self) -> bool {
        self.listen.is_some_and(|listen| listen.address.ip().is_loopback()) && !self.has_tokens()
    }

    /// Checks the settings against the rest of the server settings: the certificate of an `https`
    /// listener, the tokens of a listener other hosts can reach, the origins, the bounds.
    pub(crate) fn validate(
        &self,
        tls_configured: bool,
        listeners: &[ListenerSettings],
    ) -> Result<(), SettingsError> {
        if let Some(listen) = &self.listen {
            if listen.https && !tls_configured {
                return Err(invalid(
                    "admin.listen",
                    format!(
                        "{listen} needs a certificate: set tls_certificate_chain and tls_private_key, or \
                         tls_self_signed = true (the certificate of the tls and wss listeners)"
                    ),
                ));
            }
            if !listen.address.ip().is_loopback() && !self.has_tokens() {
                return Err(invalid(
                    "admin.listen",
                    format!(
                        "{listen} accepts other hosts than this one: it needs a token (reader_token_file or \
                         reader_token_env, admin_token_file or admin_token_env), or listen on a loopback \
                         address such as 127.0.0.1"
                    ),
                ));
            }
            if listen.address.port() != 0
                && listeners.iter().any(|listener| listener.address == listen.address)
            {
                return Err(invalid(
                    "admin.listen",
                    format!(
                        "the address {} is also the address of a Federate Protocol listener",
                        listen.address
                    ),
                ));
            }
        }
        if let (Some(reader), Some(admin)) = (&self.reader_token, &self.admin_token)
            && reader.secret() == admin.secret()
        {
            return Err(invalid(
                "admin.reader_token_file",
                "the reader token and the admin token are the same: give each role a token of its own",
            ));
        }
        for origin in &self.allowed_origins {
            super::check_origin("admin.allowed_origins", origin)?;
        }
        if self.event_log_capacity > MAX_EVENT_LOG_CAPACITY {
            return Err(invalid(
                "admin.event_log_capacity",
                format!("{} is out of range: 0 to {MAX_EVENT_LOG_CAPACITY}", self.event_log_capacity),
            ));
        }
        if self.last_values > MAX_LAST_VALUES {
            return Err(invalid(
                "admin.last_values",
                format!("{} is out of range: 0 to {MAX_LAST_VALUES}", self.last_values),
            ));
        }
        if self.event_log_files_to_keep == 0 {
            return Err(invalid("admin.event_log_files_to_keep", "keep at least one file"));
        }
        if !(1..=1_000_000).contains(&self.event_log_max_file_size_mb) {
            return Err(invalid(
                "admin.event_log_max_file_size_mb",
                format!("{} is out of range: 1 to 1000000", self.event_log_max_file_size_mb),
            ));
        }
        if let Some(directory) = &self.event_log_directory
            && directory.exists()
            && !directory.is_dir()
        {
            return Err(invalid(
                "admin.event_log_directory",
                format!("{} is not a directory", directory.display()),
            ));
        }
        if self.trace_directory.as_os_str().is_empty() {
            return Err(invalid("admin.trace_directory", "the value is empty: name a directory"));
        }
        Ok(())
    }

    /// The `[admin]` table in the syntax of the RID. Tokens are never shown: only where they come from.
    pub(super) fn write_rid(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(f, "\n[admin]")?;
        match &self.listen {
            Some(listen) => {
                writeln!(f, "listen = {}", quoted(&listen.url()))?;
                if listen.sends_tokens_in_clear() {
                    writeln!(f, "# http beyond this host: the tokens travel in clear, use https://")?;
                }
            }
            None => writeln!(f, "# no listen: the administration API is off")?,
        }
        for (name, token) in [("reader", &self.reader_token), ("admin", &self.admin_token)] {
            match token.as_ref().map(AdminToken::origin) {
                Some(TokenOrigin::File(file)) => {
                    writeln!(f, "{name}_token_file = {}", quoted(&file.display().to_string()))?
                }
                Some(TokenOrigin::Environment(variable)) => {
                    writeln!(f, "{name}_token_env = {}", quoted(variable))?
                }
                Some(TokenOrigin::Code) => writeln!(f, "# {name} token: set in code (not shown)")?,
                Some(TokenOrigin::Generated) => writeln!(f, "# {name} token: generated (not shown)")?,
                None => writeln!(f, "# no {name} token")?,
            }
        }
        if self.generates_token() {
            writeln!(
                f,
                "# no token is configured: the RTI generates an admin token at each start, in a file that only \
                 its user can read"
            )?;
        }
        let origins: Vec<String> = self.allowed_origins.iter().map(|origin| quoted(origin)).collect();
        writeln!(f, "allowed_origins = [{}]", origins.join(", "))?;
        writeln!(f, "last_values = {}", self.last_values)?;
        writeln!(f, "event_log_capacity = {}", self.event_log_capacity)?;
        match &self.event_log_directory {
            Some(directory) => {
                writeln!(f, "event_log_directory = {}", quoted(&directory.display().to_string()))?
            }
            None => writeln!(f, "# no event_log_directory: the events are kept in memory only")?,
        }
        writeln!(f, "event_log_files_to_keep = {}", self.event_log_files_to_keep)?;
        writeln!(f, "event_log_max_file_size_mb = {}", self.event_log_max_file_size_mb)?;
        writeln!(f, "trace_directory = {}", quoted(&self.trace_directory.display().to_string()))?;
        writeln!(f, "page = {}", self.page)
    }
}
