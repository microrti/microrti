//! The network link: an [`RtiLink`] over a Federate Protocol session (IEEE 1516.1-2025, 12.13), to this
//! project's RTI or to any other HLA 4 RTI.
//!
//! # RTI addresses
//!
//! [`FedProConnector`] opens a session for the RTI address of the [`RtiConfiguration`] given to Connect:
//!
//! | Address | Transport | Default port |
//! | --- | --- | --- |
//! | `tcp://host[:port]`, bare `host[:port]` | TCP | 15164 |
//! | `tls://host[:port]` | TLS 1.3 | 15165 |
//! | `ws://host[:port][/path]` | WebSocket | 80 |
//! | `wss://host[:port][/path]` | secure WebSocket | 443 |
//!
//! An empty address means [`DEFAULT_RTI_ADDRESS`]. An IPv6 address is written in brackets when a port
//! follows. With the cargo feature `fedpro` (enabled by default) a connector with default options is part
//! of the process-wide connectors, so this is all a federate needs:
//!
//! ```no_run
//! use microrti_client::{Callback, CallbackFn, CallbackModel, RtiAmbassador, RtiConfiguration, RtiResult};
//!
//! fn main() -> RtiResult<()> {
//!     let federate = CallbackFn::new(|callback: Callback| {
//!         println!("callback: {callback:?}");
//!         Ok(())
//!     });
//!     let configuration = RtiConfiguration::new()
//!         .with_rti_address("tcp://127.0.0.1:15164")
//!         .with_additional_settings("FED_TIMEOUT_RECONNECT=30");
//!     let rti = RtiAmbassador::new();
//!     rti.connect_with_configuration(federate, CallbackModel::Immediate, &configuration)?;
//!     println!("connected: {}", rti.is_connected());
//!     rti.disconnect()
//! }
//! ```
//!
//! # Settings of the federate
//!
//! The settings of Table 32 and the TLS behaviour of 12.13.5.1 are fields of [`FedProOptions`]. A federate
//! sets them in code (`RtiAmbassador::with_connector(FedProConnector::new(options))`) or, without code,
//! through the additional settings of the [`RtiConfiguration`]: one `KEY=VALUE` per line, blank lines and
//! lines starting with `#` are skipped, keys are not case sensitive, times are seconds and may have a
//! fraction.
//!
//! | Key | Meaning | Default |
//! | --- | --- | --- |
//! | `FED_INT_HEART` | idle time after which a heartbeat is sent (Table 32) | 60 |
//! | `FED_TIMEOUT_HEART` | RTI silence after which the connection is given up and resumed (Table 32) | 180 |
//! | `FED_TIMEOUT_RECONNECT` | time after which resuming is given up and the connection is lost (Table 32) | 600 |
//! | `FED_INT_RECONNECT` | pause between two reconnection attempts (not in the standard) | 1 |
//! | `FED_TIMEOUT_CONNECT` | bound on one connection attempt and on the session start-up (not in the standard) | 10 |
//! | `TLS_TRUST_ANCHORS` | PEM file with the certificates the RTI certificate must chain to; without it TLS only encrypts | none |
//! | `TLS_SERVER_NAME` | name the RTI certificate must match, when it is not the host of the address | host |
//!
//! Lines whose key does not start with `FED_` or `TLS_` are left to the RTI, which receives the additional
//! settings unchanged in the Connect request (see `microrti_core::settings`).
//!
//! The [`ConfigurationResult`](crate::ConfigurationResult) of Connect tells what happened to them: the
//! link reports the RTI address it reached and the keys it applied, and the RTI ambassador completes the
//! answer of the RTI with that (`address_used`, `SettingsApplied`, the keys in the message). An unknown
//! `FED_`/`TLS_` key or an unusable value does not stop the connection (4.2): that line is skipped, the
//! others are applied, and the result is `SettingsFailedToParse` with the line and the reason in the
//! message.
//!
//! One exception, a deliberate deviation from 4.2: for a `tls://` or `wss://` address, when no trust
//! anchors are in effect (none set in code, none from a usable `TLS_TRUST_ANCHORS` line), a line that may
//! be the trust anchors written wrong fails Connect with `ConnectionFailed` naming the line and the key:
//! a `TLS_` key that cannot be used (`TLS_TRUST_ANCHORS` with an empty value, a key the link does not know
//! such as `TLS_TRUST_ANCHOR`, a server name with a blank, `=`, `;` or `,` in it), a line without `=` that
//! starts with `TLS_`, and any other line that names trust anchors in its text, behind another key too
//! (its letters, all marks set aside, contain `TLSTRUST` or `TRUSTANCHOR`: `export TLS_TRUST_ANCHORS=...`,
//! `FED_INT_HEART=5;TLS_TRUST_ANCHORS=...`, `TLS-TRUST-ANCHORS=...`, `TRUST_ANCHORS=...`). Connecting
//! would then silently drop the validation of the RTI certificate the federate asked for (12.13.5.1), and
//! send the credentials of Connect to whoever answers. The decision is taken on the key and the text of
//! each line. `TLS_SERVER_NAME=` with an empty value never stops
//! Connect: without trust anchors the name is only sent to the server (SNI), with them the certificate is
//! validated against the host of the address instead, as without the line. Nor does any line once trust
//! anchors are in effect: the certificate is validated whatever it says. A byte order mark at the start
//! of the text is no part of the first key.
//!
//! # Faults
//!
//! * The RTI cannot be reached, or refuses the session, at Connect: `ConnectionFailed`. So do an address
//!   that cannot be parsed and, over TLS without trust anchors, a line that may be trust anchors written
//!   wrong (see above).
//! * A broken connection is repaired by the session layer (12.13.4.4): calls wait, nothing is lost, the
//!   federate does not notice.
//! * The session cannot be resumed within `FED_TIMEOUT_RECONNECT`, or the RTI has purged it: services
//!   fail with `NotConnected` and the federate ambassador receives Connection Lost (4.4).
//! * Disconnect terminates the session (`CTRL_TERMINATE_SESSION`) and closes the transport.
//!
//! The link owns a small I/O runtime with one thread. Its methods block and therefore must not be called
//! from inside an asynchronous task.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use microrti_core::settings::{Setting, entries, is_federate_key};
use microrti_fedpro::blocking::ClientSession;
use microrti_fedpro::frame::DEFAULT_MAX_MESSAGE_SIZE;
use microrti_fedpro::{CallbackResponder, ClientConfig, Endpoint, FedProError, SessionState, TransportKind};
pub use microrti_fedpro::{TlsMode, TrustAnchors};
use microrti_proto::{CallRequest, CallResponse, CallbackResponse};

use crate::link::{ConfigurationUsage, Connectors, LinkCallback, LinkError, LinkFactory, LinkState, RtiLink};
use crate::types::RtiConfiguration;

/// The RTI address used when the federate gives none: TCP to the local host on the default port 15164.
pub const DEFAULT_RTI_ADDRESS: &str = "tcp://localhost:15164";

/// The address schemes served by [`FedProConnector`].
pub const SCHEMES: [&str; 4] = ["tcp", "tls", "ws", "wss"];

/// How long one wait inside an unbounded [`RtiLink::next_callback`] lasts before the link looks at its
/// own state again.
const UNBOUNDED_WAIT_SLICE: Duration = Duration::from_secs(1);

/// A setting of the federate side that cannot be used.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("additional settings, line {line}: {message}")]
pub struct SettingsError {
    /// Line of the additional settings text, starting at 1.
    pub line: usize,
    /// What is wrong with it.
    pub message: String,
}

/// What [`FedProOptions::apply_usable_settings`] did with an additional settings text.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SettingsOutcome {
    /// Keys of the settings applied, in upper case, in the order of the text.
    pub applied: Vec<String>,
    /// The lines of the federate side that could not be used; they changed nothing.
    pub errors: Vec<SettingsError>,
}

/// The settings of the federate side of a Federate Protocol session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FedProOptions {
    /// `FED_INT_HEART` (Table 32): a heartbeat is sent when nothing was sent for this long. Default 60 s.
    pub fed_int_heart: Duration,
    /// `FED_TIMEOUT_HEART` (Table 32): when the RTI was silent for this long the connection is given up
    /// and the session resumed on a new one. Default 180 s.
    pub fed_timeout_heart: Duration,
    /// `FED_TIMEOUT_RECONNECT` (Table 32): when the session could not be resumed within this time it is
    /// lost for good. Default 600 s.
    pub fed_timeout_reconnect: Duration,
    /// `FED_INT_RECONNECT`: pause between two reconnection attempts. Default 1 s.
    pub fed_int_reconnect: Duration,
    /// `FED_TIMEOUT_CONNECT`: bound on one connection attempt (handshakes included) and on the wait for
    /// the session to be confirmed. Default 10 s.
    pub fed_timeout_connect: Duration,
    /// TLS behaviour of the `tls` and `wss` transports (12.13.5.1): encryption only (the default), or
    /// validation of the RTI certificate against trust anchors.
    pub tls: TlsMode,
    /// Name the RTI certificate must match (also sent as SNI); the host of the address when `None`.
    pub tls_server_name: Option<String>,
    /// Largest message accepted from the RTI, in bytes, header included. Default 64 MiB. A larger call
    /// response makes its call fail with `RTIinternalError` and the session goes on; a larger callback
    /// ends the session (the Connection Lost callback names it), since it would be lost unnoticed. Over
    /// WebSocket, any message more than 1 MiB above the limit ends the session.
    pub max_message_size: usize,
}

impl Default for FedProOptions {
    fn default() -> Self {
        FedProOptions {
            fed_int_heart: microrti_fedpro::FED_INT_HEART,
            fed_timeout_heart: microrti_fedpro::FED_TIMEOUT_HEART,
            fed_timeout_reconnect: microrti_fedpro::FED_TIMEOUT_RECONNECT,
            fed_int_reconnect: Duration::from_secs(1),
            fed_timeout_connect: Duration::from_secs(10),
            tls: TlsMode::EncryptionOnly,
            tls_server_name: None,
            max_message_size: DEFAULT_MAX_MESSAGE_SIZE,
        }
    }
}

impl FedProOptions {
    /// The defaults of Table 32, TLS without certificate validation.
    pub fn new() -> Self {
        Self::default()
    }

    /// Validates the RTI certificate against the certificates of a PEM file (read at every connection
    /// attempt).
    #[must_use]
    pub fn with_trust_anchors_file(mut self, path: impl Into<PathBuf>) -> Self {
        self.tls = TlsMode::ServerAuth(TrustAnchors::PemFile(path.into()));
        self
    }

    /// Validates the RTI certificate against certificates given as PEM text.
    #[must_use]
    pub fn with_trust_anchors_pem(mut self, pem: impl Into<Vec<u8>>) -> Self {
        self.tls = TlsMode::ServerAuth(TrustAnchors::Pem(pem.into()));
        self
    }

    /// Sets the name the RTI certificate must match when it is not the host of the RTI address.
    #[must_use]
    pub fn with_tls_server_name(mut self, name: impl Into<String>) -> Self {
        self.tls_server_name = Some(name.into());
        self
    }

    /// Applies the `KEY=VALUE` lines of an additional settings text (see the [module documentation](self)
    /// for the keys). Returns how many settings were applied; lines meant for the RTI are skipped. Stops
    /// at the first line that cannot be used.
    pub fn apply_settings(&mut self, additional_settings: &str) -> Result<usize, SettingsError> {
        let mut applied = 0;
        for setting in entries(additional_settings).filter(Setting::is_federate_side) {
            self.apply_setting(&setting)?;
            applied += 1;
        }
        Ok(applied)
    }

    /// Applies every usable `KEY=VALUE` line of the federate side of an additional settings text and
    /// reports the others instead of stopping at them, as Connect does (4.2). Lines meant for the RTI are
    /// skipped.
    pub fn apply_usable_settings(&mut self, additional_settings: &str) -> SettingsOutcome {
        let mut outcome = SettingsOutcome::default();
        for setting in entries(additional_settings).filter(Setting::is_federate_side) {
            match self.apply_setting(&setting) {
                Ok(key) => outcome.applied.push(key),
                Err(error) => outcome.errors.push(error),
            }
        }
        outcome
    }

    /// Applies one setting of the federate side; returns its key in upper case.
    fn apply_setting(&mut self, setting: &Setting<'_>) -> Result<String, SettingsError> {
        let key = setting.key.unwrap_or_default().to_ascii_uppercase();
        match self.apply(&key, setting.value) {
            Ok(()) => Ok(key),
            Err(message) => Err(SettingsError { line: setting.line, message: format!("{key}: {message}") }),
        }
    }

    fn apply(&mut self, key: &str, value: &str) -> Result<(), String> {
        match key {
            "FED_INT_HEART" => self.fed_int_heart = seconds(value, false)?,
            "FED_TIMEOUT_HEART" => self.fed_timeout_heart = seconds(value, false)?,
            "FED_TIMEOUT_RECONNECT" => self.fed_timeout_reconnect = seconds(value, true)?,
            "FED_INT_RECONNECT" => self.fed_int_reconnect = seconds(value, true)?,
            "FED_TIMEOUT_CONNECT" => self.fed_timeout_connect = seconds(value, false)?,
            "TLS_TRUST_ANCHORS" => {
                if value.is_empty() {
                    return Err("the path of a PEM file is expected".to_owned());
                }
                self.tls = TlsMode::ServerAuth(TrustAnchors::PemFile(PathBuf::from(value)));
            }
            "TLS_SERVER_NAME" => {
                // One name: a host name has no blank, `=`, `;` or `,`, which would hide other settings.
                let separator = |c: char| c.is_whitespace() || matches!(c, '=' | ';' | ',');
                if value.is_empty() || value.contains(separator) {
                    return Err("a host name is expected".to_owned());
                }
                self.tls_server_name = Some(value.to_owned());
            }
            _ => {
                return Err("unknown setting (known: FED_INT_HEART, FED_TIMEOUT_HEART, \
                            FED_TIMEOUT_RECONNECT, FED_INT_RECONNECT, FED_TIMEOUT_CONNECT, \
                            TLS_TRUST_ANCHORS, TLS_SERVER_NAME)"
                    .to_owned());
            }
        }
        Ok(())
    }

    /// The session settings for one endpoint.
    pub fn client_config(&self, endpoint: Endpoint) -> ClientConfig {
        let mut endpoint = endpoint.with_tls(self.tls.clone());
        if let Some(name) = &self.tls_server_name {
            endpoint = endpoint.with_server_name(name.clone());
        }
        let mut config = ClientConfig::new(endpoint);
        config.fed_int_heart = self.fed_int_heart;
        config.fed_timeout_heart = self.fed_timeout_heart;
        config.fed_timeout_reconnect = self.fed_timeout_reconnect;
        config.reconnect_interval = self.fed_int_reconnect;
        config.connect_timeout = self.fed_timeout_connect;
        config.new_session_timeout = self.fed_timeout_connect;
        config.max_message_size = self.max_message_size;
        config
    }
}

/// The lines of an additional settings text that may be trust anchors written wrong, described as by
/// [`SettingsError`], in the order of the text. Decided on the key and the text of each line, never on a
/// message:
///
/// * a line with a `TLS_` key that cannot be used (its error in `errors`), except `TLS_SERVER_NAME` with
///   an empty value: a name alone cannot turn the validation of a certificate off;
/// * a line without `=` that starts with `TLS_` (`TLS_SERVER_NAME rti.example`);
/// * any other line that names trust anchors in its text, behind another key too: once blanks,
///   punctuation and every other mark are set aside, the letters of its key, or of a part of its value
///   between `.`, `/` and `\\`, contain `TLSTRUST` or `TRUSTANCHOR` (`export TLS_TRUST_ANCHORS=...`,
///   `FED_INT_HEART=5;TLS_TRUST_ANCHORS=...`, `TLS-TRUST-ANCHORS=...`, `TRUST_ANCHORS=...`, a carriage
///   return or U+2028 between two keys, fullwidth letters). A usable `TLS_SERVER_NAME` line is not read
///   so: its value is one host name, with no blank, `=`, `;` or `,` to hide another key behind
///   (`TLS_SERVER_NAME=trust-anchor.example.com` connects).
///
/// Lines that name trust anchors for another reason are refused too, without trust anchors in effect
/// only: an RTI-side line `description=under the TLS trust policy`. Other spellings of a key of trust
/// anchors pass, as any line the link does not know goes to the RTI: letters of another script that look
/// alike, words of other tools (`CA_FILE`, `SSL_CA_FILE`), `ANCHORS`, letters swapped (`TRUST_ANCHROS`).
///
/// Called only when no trust anchors are in effect: a usable `TLS_TRUST_ANCHORS` line puts them in effect.
fn unusable_tls_lines(settings: &str, errors: &[SettingsError]) -> Vec<String> {
    let mut lines: Vec<SettingsError> = Vec::new();
    for setting in entries(settings) {
        let label = match setting.key {
            Some(key) => key.to_owned(),
            None => {
                let word =
                    setting.value.split(|c: char| c.is_whitespace() || c == ':').next().unwrap_or_default();
                word.to_ascii_uppercase()
            }
        };
        let unusable_tls_key = setting.key.is_some_and(|key| {
            is_federate_key(key)
                && starts_with_tls_key(key)
                && !(key.eq_ignore_ascii_case("TLS_SERVER_NAME") && setting.value.is_empty())
        });
        let error = errors.iter().find(|error| error.line == setting.line);
        let usable_server_name =
            setting.key.is_some_and(|key| key.eq_ignore_ascii_case("TLS_SERVER_NAME")) && error.is_none();
        if let (true, Some(error)) = (unusable_tls_key, error) {
            lines.push(error.clone());
        } else if setting.key.is_none() && starts_with_tls_key(setting.value) {
            lines.push(SettingsError {
                line: setting.line,
                message: format!("{label}: a KEY=VALUE line is expected"),
            });
        } else if !usable_server_name && names_trust_anchors(setting.key, setting.value) {
            lines.push(SettingsError {
                line: setting.line,
                message: format!(
                    "{label}: the line names trust anchors but is no usable TLS_TRUST_ANCHORS line"
                ),
            });
        }
    }
    lines.iter().map(ToString::to_string).collect()
}

/// True when the key, or a part of the value between `.`, `/` and `\\` (a host name, a path), has letters
/// and digits that contain `TLSTRUST` or `TRUSTANCHOR`, in upper case, fullwidth letters taken as the
/// letters they show, every other mark set aside. A line without key is read as a value.
fn names_trust_anchors(key: Option<&str>, value: &str) -> bool {
    let names = |text: &str| {
        let letters: String = text
            .chars()
            .map(|c| match c {
                // Fullwidth forms of the ASCII characters (U+FF01 to U+FF5E).
                '\u{ff01}'..='\u{ff5e}' => char::from_u32(u32::from(c) - 0xfee0).unwrap_or(c),
                _ => c,
            })
            .filter(char::is_ascii_alphanumeric)
            .map(|c| c.to_ascii_uppercase())
            .collect();
        letters.contains("TLSTRUST") || letters.contains("TRUSTANCHOR")
    };
    key.is_some_and(names) || value.split(['.', '/', '\\']).any(names)
}

/// True for a text that starts with `TLS_`, in any case.
fn starts_with_tls_key(text: &str) -> bool {
    text.get(..4).is_some_and(|prefix| prefix.eq_ignore_ascii_case("TLS_"))
}

/// Parses a time in seconds, with an optional fraction.
fn seconds(value: &str, zero_allowed: bool) -> Result<Duration, String> {
    let number: f64 = value.parse().map_err(|_| format!("`{value}` is not a number of seconds"))?;
    if !number.is_finite() {
        return Err(format!("`{value}` is not a number of seconds"));
    }
    if number < 0.0 || (number == 0.0 && !zero_allowed) {
        let bound = if zero_allowed { "must not be negative" } else { "must be greater than zero" };
        return Err(format!("`{value}`: the time {bound}"));
    }
    Duration::try_from_secs_f64(number).map_err(|_| format!("`{value}` is too large"))
}

/// Opens Federate Protocol links: the connector for the address schemes `tcp`, `tls`, `ws`, `wss` and
/// for addresses without a scheme.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FedProConnector {
    options: FedProOptions,
}

impl FedProConnector {
    /// A connector whose links start from `options`; the additional settings of each Connect are applied
    /// on top of them.
    pub fn new(options: FedProOptions) -> Self {
        FedProConnector { options }
    }

    /// The options every link of this connector starts from.
    pub fn options(&self) -> &FedProOptions {
        &self.options
    }

    /// Registers this connector in `connectors` for the four schemes and as the default connector.
    pub fn register(&self, connectors: &mut Connectors) {
        for scheme in SCHEMES {
            connectors.register(scheme, self.clone());
        }
        connectors.register_default(self.clone());
    }

    /// A connector set holding only this connector, for
    /// [`RtiAmbassador::with_connectors`](crate::RtiAmbassador::with_connectors).
    pub fn connectors(&self) -> Connectors {
        let mut connectors = Connectors::new();
        self.register(&mut connectors);
        connectors
    }

    /// Makes this connector the process-wide one for the four schemes and for addresses without a scheme
    /// (used by [`RtiAmbassador::new`](crate::RtiAmbassador::new)), in place of the built-in connector
    /// with default options.
    pub fn register_globally(&self) {
        for scheme in SCHEMES {
            crate::link::register_connector(scheme, self.clone());
        }
        crate::link::register_default_connector(self.clone());
    }

    /// Establishes a session with the RTI at `endpoint`, using the options of this connector as they are
    /// except for the TLS behaviour, which is taken from the options and not from the endpoint.
    pub fn connect(&self, endpoint: Endpoint) -> Result<FedProLink, LinkError> {
        FedProLink::connect(self.options.client_config(endpoint))
    }

    /// What [`LinkFactory::open`] does, giving the link itself: for a connector of the application's own
    /// that wraps this one and keeps the link, to watch [`FedProLink::is_reconnecting`] for example.
    pub fn open_link(&self, configuration: &RtiConfiguration) -> Result<FedProLink, LinkError> {
        let given = configuration.rti_address().trim();
        let address = if given.is_empty() { DEFAULT_RTI_ADDRESS } else { given };
        let endpoint: Endpoint =
            address.parse().map_err(|error: FedProError| LinkError::Unreachable(error.to_string()))?;
        let settings = configuration.additional_settings();
        let mut options = self.options.clone();
        let outcome = options.apply_usable_settings(settings);
        // Over TLS, without trust anchors in effect, a TLS line that cannot be used may be the trust
        // anchors written wrong: connecting would silently skip the validation of the RTI certificate
        // (12.13.5.1). A deliberate deviation from 4.2, which lets unparsed settings pass, kept to the
        // lines that can have that effect.
        let encrypted = matches!(endpoint.kind, TransportKind::Tls | TransportKind::WebSocketSecure);
        if encrypted && options.tls == TlsMode::EncryptionOnly {
            let reasons = unusable_tls_lines(settings, &outcome.errors);
            if !reasons.is_empty() {
                return Err(LinkError::Unreachable(format!(
                    "{}: over TLS such a line may be the trust anchors written wrong, and the RTI \
                     certificate cannot be validated as asked; no connection is made",
                    reasons.join("; ")
                )));
            }
        }
        let mut link = FedProLink::connect(options.client_config(endpoint))?;
        link.usage = ConfigurationUsage {
            address_used: !given.is_empty(),
            applied_settings: outcome.applied,
            unparsed_settings: outcome
                .errors
                .iter()
                .map(|error| format!("line {}: {}", error.line, error.message))
                .collect(),
            ..ConfigurationUsage::default()
        };
        if !link.usage.unparsed_settings.is_empty() {
            let endpoint = &link.endpoint;
            let unparsed = link.usage.unparsed_settings.join("; ");
            tracing::warn!(%endpoint, %unparsed, "additional settings not usable, connected without them");
        }
        Ok(link)
    }
}

impl LinkFactory for FedProConnector {
    /// Opens a session with the RTI at the RTI address of `configuration` (the default address when it is
    /// empty), with the options of this connector and the usable settings of the configuration on top.
    /// The link reports both in its [`RtiLink::configuration_usage`].
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        Ok(Arc::new(self.open_link(configuration)?))
    }
}

/// An [`RtiLink`] over one Federate Protocol session.
pub struct FedProLink {
    session: ClientSession,
    endpoint: String,
    /// What [`FedProConnector`] did with the configuration of Connect; nothing for a link made by
    /// [`FedProLink::connect`].
    usage: ConfigurationUsage,
    /// The means to answer the callback requests handed out and not answered yet, by link token.
    responders: Mutex<BTreeMap<u64, CallbackResponder>>,
    next_token: AtomicU64,
    closed: AtomicBool,
}

impl std::fmt::Debug for FedProLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FedProLink")
            .field("endpoint", &self.endpoint)
            .field("session_id", &format_args!("{:016x}", self.session.session_id()))
            .field("state", &self.state())
            .finish()
    }
}

impl FedProLink {
    /// Connects to the RTI and establishes a session. Fails with [`LinkError::Unreachable`] when the RTI
    /// cannot be reached, refuses the session or the settings cannot be used.
    pub fn connect(config: ClientConfig) -> Result<FedProLink, LinkError> {
        let endpoint = config.endpoint.to_string();
        match ClientSession::connect(config) {
            Ok(session) => {
                let id = format!("{:016x}", session.session_id());
                tracing::debug!(%endpoint, session = %id, "session established");
                Ok(FedProLink {
                    session,
                    endpoint,
                    usage: ConfigurationUsage::default(),
                    responders: Mutex::new(BTreeMap::new()),
                    next_token: AtomicU64::new(1),
                    closed: AtomicBool::new(false),
                })
            }
            Err(error) => Err(LinkError::Unreachable(format!("{endpoint}: {error}"))),
        }
    }

    /// The RTI endpoint of this link, in the textual form of an RTI address.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// The session identifier the RTI assigned.
    pub fn session_id(&self) -> u64 {
        self.session.session_id()
    }

    /// `true` while the session is repairing a broken connection (invisible through [`RtiLink::state`]).
    pub fn is_reconnecting(&self) -> bool {
        self.session.state() == SessionState::Reconnecting
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn failure(&self, error: FedProError) -> LinkError {
        match error {
            FedProError::Closed => LinkError::Closed,
            // A response larger than `max_message_size` fails its call alone while the session goes on.
            error @ FedProError::MessageTooLarge { .. } if self.session.state().is_active() => {
                LinkError::Failed(error.to_string())
            }
            other => LinkError::Lost(other.to_string()),
        }
    }
}

impl RtiLink for FedProLink {
    fn call(&self, request: CallRequest) -> Result<CallResponse, LinkError> {
        if self.is_closed() {
            return Err(LinkError::Closed);
        }
        self.session.call(request).map_err(|error| self.failure(error))
    }

    /// The session matches each response with its request by sequence number (12.13.4): a response that
    /// arrives after its call was given up is dropped.
    fn call_timeout(
        &self,
        request: CallRequest,
        timeout: Duration,
    ) -> Result<Option<CallResponse>, LinkError> {
        if self.is_closed() {
            return Err(LinkError::Closed);
        }
        self.session.call_timeout(request, timeout).map_err(|error| self.failure(error))
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        loop {
            if self.is_closed() {
                return Err(LinkError::Closed);
            }
            match self.session.next_callback(timeout.unwrap_or(UNBOUNDED_WAIT_SLICE)) {
                Ok(Some(callback)) => {
                    let (request, responder) = callback.into_parts();
                    let id = self.next_token.fetch_add(1, Ordering::Relaxed);
                    self.responders.lock().unwrap_or_else(PoisonError::into_inner).insert(id, responder);
                    return Ok(Some(LinkCallback { id, request }));
                }
                Ok(None) if timeout.is_some() => return Ok(None),
                Ok(None) => {}
                Err(_) if self.is_closed() => return Err(LinkError::Closed),
                Err(error) => return Err(self.failure(error)),
            }
        }
    }

    fn respond(&self, id: u64, response: CallbackResponse) -> Result<(), LinkError> {
        let responder = self.responders.lock().unwrap_or_else(PoisonError::into_inner).remove(&id);
        match responder {
            Some(responder) => {
                responder.respond(response);
                Ok(())
            }
            None if self.is_closed() => Err(LinkError::Closed),
            None => Err(LinkError::Failed(format!("no callback request with token {id} awaits a response"))),
        }
    }

    fn state(&self) -> LinkState {
        if self.is_closed() {
            return LinkState::Closed;
        }
        match self.session.state() {
            SessionState::Lost(reason) => LinkState::Lost(reason.to_string()),
            // Connected, reconnecting or resumed: the session still carries calls.
            state if state.is_active() => LinkState::Open,
            // Terminated, and any other end a later version of the session layer may tell apart.
            _ => LinkState::Closed,
        }
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        // CTRL_TERMINATE_SESSION, wait for the confirmation, close the transport (12.13.4.6 a) 6). This
        // also ends the callback stream, which wakes a blocked `next_callback`.
        if let Err(error) = self.session.terminate() {
            let endpoint = &self.endpoint;
            tracing::debug!(%endpoint, %error, "the RTI did not confirm the end of the session");
        }
        // The callbacks still unanswered belong to a session that is over.
        let unanswered = std::mem::take(&mut *self.responders.lock().unwrap_or_else(PoisonError::into_inner));
        drop(unanswered);
    }

    fn configuration_usage(&self) -> ConfigurationUsage {
        self.usage.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_the_ones_of_table_32() {
        let options = FedProOptions::new();
        assert_eq!(options.fed_int_heart, Duration::from_secs(60));
        assert_eq!(options.fed_timeout_heart, Duration::from_secs(180));
        assert_eq!(options.fed_timeout_reconnect, Duration::from_secs(600));
        assert_eq!(options.tls, TlsMode::EncryptionOnly);
        let config = options.client_config("tls://rti.example".parse().unwrap());
        assert_eq!(config.fed_int_heart, Duration::from_secs(60));
        assert_eq!(config.endpoint.port, 15165);
        assert_eq!(config.endpoint.tls, TlsMode::EncryptionOnly);
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn additional_settings_are_applied() {
        let mut options = FedProOptions::new();
        let text = "# federate side\n\
                    FED_INT_HEART=5\r\n\
                    fed_timeout_heart = 12.5\n\
                    \n\
                    FED_TIMEOUT_RECONNECT=0\n\
                    FED_INT_RECONNECT=0.05\n\
                    FED_TIMEOUT_CONNECT=3\n\
                    TLS_TRUST_ANCHORS=/etc/rti/ca.pem\n\
                    TLS_SERVER_NAME= rti.example \n\
                    vendorSetting=whatever\n\
                    a line for the RTI without key\n";
        assert_eq!(options.apply_settings(text), Ok(7));
        assert_eq!(options.fed_int_heart, Duration::from_secs(5));
        assert_eq!(options.fed_timeout_heart, Duration::from_millis(12_500));
        assert_eq!(options.fed_timeout_reconnect, Duration::ZERO);
        assert_eq!(options.fed_int_reconnect, Duration::from_millis(50));
        assert_eq!(options.fed_timeout_connect, Duration::from_secs(3));
        assert_eq!(options.tls, TlsMode::ServerAuth(TrustAnchors::PemFile("/etc/rti/ca.pem".into())));
        assert_eq!(options.tls_server_name.as_deref(), Some("rti.example"));

        let config = options.client_config("wss://10.0.0.1:8443/fedpro".parse().unwrap());
        assert_eq!(config.reconnect_interval, Duration::from_millis(50));
        assert_eq!(config.connect_timeout, Duration::from_secs(3));
        assert_eq!(config.endpoint.server_name.as_deref(), Some("rti.example"));
        assert!(matches!(config.endpoint.tls, TlsMode::ServerAuth(_)));
        assert_eq!(config.endpoint.path, "/fedpro");
    }

    #[test]
    fn unusable_settings_are_reported_with_their_line() {
        for (text, line, fragment) in [
            ("FED_INT_HEART=soon", 1, "not a number"),
            ("\nFED_INT_HEART=0", 2, "greater than zero"),
            ("FED_TIMEOUT_HEART=-1", 1, "greater than zero"),
            ("FED_TIMEOUT_RECONNECT=-0.5", 1, "must not be negative"),
            ("FED_TIMEOUT_RECONNECT=inf", 1, "not a number"),
            ("FED_TIMEOUT_CONNECT=1e300", 1, "too large"),
            ("x=1\nFED_TIMEOUT=3", 2, "unknown setting"),
            ("TLS_TRUST_ANCHORS=", 1, "PEM file"),
            ("TLS_SERVER_NAME=", 1, "host name"),
            ("TLS_VERSION=1.2", 1, "unknown setting"),
        ] {
            let mut options = FedProOptions::new();
            let error = options.apply_settings(text).unwrap_err();
            assert_eq!(error.line, line, "{text:?}");
            assert!(error.message.contains(fragment), "{text:?} gave {error}");
            assert!(error.to_string().starts_with(&format!("additional settings, line {line}: ")));
        }
    }

    #[test]
    fn typed_options() {
        let options = FedProOptions::new().with_trust_anchors_pem("PEM").with_tls_server_name("rti");
        assert_eq!(options.tls, TlsMode::ServerAuth(TrustAnchors::Pem(b"PEM".to_vec())));
        let options = options.with_trust_anchors_file("/ca.pem");
        assert_eq!(options.tls, TlsMode::ServerAuth(TrustAnchors::PemFile("/ca.pem".into())));
        let connector = FedProConnector::new(options.clone());
        assert_eq!(connector.options(), &options);
        assert_eq!(connector.connectors().schemes(), ["tcp", "tls", "ws", "wss"]);
        assert!(connector.connectors().resolve("rti.example:15164").is_some());
        assert!(connector.connectors().resolve("").is_some());
        assert!(connector.connectors().resolve("http://rti.example").is_none());
    }

    #[test]
    fn unusable_addresses_and_settings_are_unreachable() {
        let connector = FedProConnector::default();
        let open = |address: &str, settings: &str| {
            let configuration =
                RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
            match connector.open(&configuration) {
                Ok(_) => panic!("{address:?} opened a link"),
                Err(error) => error,
            }
        };
        let bad_port = open("tcp://rti.example:port", "");
        assert!(matches!(&bad_port, LinkError::Unreachable(text) if text.contains("port")), "{bad_port:?}");
        assert!(matches!(open("tcp://", ""), LinkError::Unreachable(_)));
        // Unusable trust anchors on an encrypted transport: refused before any attempt to connect.
        for address in ["tls://127.0.0.1:1", "wss://127.0.0.1:1/fedpro"] {
            let error = open(address, "FED_INT_HEART=5\nTLS_TRUST_ANCHORS=\n");
            let LinkError::Unreachable(text) = &error else { panic!("{address}: {error:?}") };
            assert!(
                text.starts_with("additional settings, line 2: TLS_TRUST_ANCHORS: "),
                "{address}: {text}"
            );
            assert!(text.contains("cannot be validated"), "{address}: {text}");
        }
    }

    #[test]
    fn unusable_settings_do_not_stop_the_others() {
        let mut options = FedProOptions::new();
        let text =
            "FED_INT_HEART=5\nFED_TIMEOUT_HEART=never\nvendorOption=x\nfed_timeout_connect=2\nFED_NOPE=1\n";
        let outcome = options.apply_usable_settings(text);
        assert_eq!(outcome.applied, ["FED_INT_HEART", "FED_TIMEOUT_CONNECT"]);
        let lines: Vec<usize> = outcome.errors.iter().map(|error| error.line).collect();
        assert_eq!(lines, [2, 5]);
        assert!(outcome.errors[0].message.starts_with("FED_TIMEOUT_HEART: "), "{:?}", outcome.errors);
        assert!(outcome.errors[1].message.contains("unknown setting"), "{:?}", outcome.errors);
        // The unusable lines changed nothing, the others took effect.
        assert_eq!(options.fed_int_heart, Duration::from_secs(5));
        assert_eq!(options.fed_timeout_heart, FedProOptions::new().fed_timeout_heart);
        assert_eq!(options.fed_timeout_connect, Duration::from_secs(2));
        assert_eq!(
            FedProOptions::new().apply_usable_settings("color=blue\n# FED_X=1"),
            SettingsOutcome::default()
        );
        // The strict variant stops at the first unusable line.
        let mut strict = FedProOptions::new();
        assert_eq!(strict.apply_settings(text).map_err(|error| error.line), Err(2));
        assert_eq!(strict.fed_int_heart, Duration::from_secs(5));
        assert_eq!(strict.fed_timeout_connect, FedProOptions::new().fed_timeout_connect);
    }

    #[test]
    fn unusable_trust_anchors_are_refused_only_where_they_would_matter() {
        // Plain transports do not use them, and anchors set in code keep the validation on: the connector
        // goes on and only fails because nobody listens on port 1.
        for settings in ["TLS_TRUST_ANCHORS=", "TLS_TRUST_ANCHOR=/ca.pem", "TLS_TRUST_ANCHORS /ca.pem"] {
            for (options, address) in [
                (FedProOptions::new(), "tcp://127.0.0.1:1"),
                (FedProOptions::new(), "ws://127.0.0.1:1"),
                (FedProOptions::new().with_trust_anchors_pem("PEM"), "tls://127.0.0.1:1"),
                (FedProOptions::new().with_trust_anchors_pem("PEM"), "wss://127.0.0.1:1"),
            ] {
                let mut options = options;
                options.fed_timeout_connect = Duration::from_secs(2);
                let configuration =
                    RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
                let error = match FedProConnector::new(options).open(&configuration) {
                    Ok(_) => panic!("{address} opened a link"),
                    Err(error) => error,
                };
                let LinkError::Unreachable(text) = &error else { panic!("{address}: {error:?}") };
                assert!(!text.contains("cannot be validated"), "{address} {settings:?}: {text}");
                assert!(text.contains("127.0.0.1:1"), "{address} {settings:?}: {text}");
            }
        }
    }

    #[test]
    fn unusable_tls_lines_are_refused_over_tls_before_any_attempt() {
        // Without trust anchors in code, any TLS line that cannot be used may be the trust anchors written
        // wrong: refused with every such line named, and nothing else.
        let connector = FedProConnector::default();
        for address in ["tls://127.0.0.1:1", "wss://127.0.0.1:1/fedpro"] {
            for (settings, expected) in [
                (
                    "TLS_TRUST_ANCHOR=/ca.pem",
                    "additional settings, line 1: TLS_TRUST_ANCHOR: unknown setting (known: ",
                ),
                (
                    "FED_INT_HEART=5\n\n tls_trust_anchors : /ca.pem\nvendorOption",
                    "additional settings, line 3: TLS_TRUST_ANCHORS: a KEY=VALUE line is expected: over TLS",
                ),
                (
                    "FED_INT_HEART=never\nTLS_X=1\nTLS_SERVER_NAME=",
                    "additional settings, line 2: TLS_X: unknown setting",
                ),
                // Decided on the key: a server name in front of the anchors hides nothing.
                (
                    "TLS_SERVER_NAME x TLS_TRUST_ANCHORS /ca.pem",
                    "additional settings, line 1: TLS_SERVER_NAME: a KEY=VALUE line is expected: over TLS",
                ),
                (
                    "TLS_SERVER_NAME:TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: TLS_SERVER_NAME:TLS_TRUST_ANCHORS: unknown setting",
                ),
                (
                    "TLS_SERVER_NAME=127.0.0.1;TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: TLS_SERVER_NAME: a host name is expected: over TLS",
                ),
                (
                    "TLS_SERVER_NAME=127.0.0.1 TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: TLS_SERVER_NAME: a host name is expected: over TLS",
                ),
                // A key the RTI would get that may be the anchors, with or without `=`.
                (
                    "export TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: export TLS_TRUST_ANCHORS: the line names trust anchors",
                ),
                (
                    "export tls_trust_anchors /ca.pem",
                    "additional settings, line 1: EXPORT: the line names trust anchors",
                ),
                // Behind another key, whatever separates them, and in other spellings.
                (
                    "FED_INT_RECONNECT=1;TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: FED_INT_RECONNECT: the line names trust anchors",
                ),
                (
                    "vendorOption=1,TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: vendorOption: the line names trust anchors",
                ),
                (
                    "FED_TIMEOUT_CONNECT=10\rTLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: FED_TIMEOUT_CONNECT: the line names trust anchors",
                ),
                (
                    "FED_TIMEOUT_CONNECT=10\u{2028}TLS_TRUST_ANCHORS=/ca.pem",
                    "additional settings, line 1: FED_TIMEOUT_CONNECT: the line names trust anchors",
                ),
                (
                    "TLS-TRUST-ANCHORS=/ca.pem",
                    "additional settings, line 1: TLS-TRUST-ANCHORS: the line names",
                ),
                (
                    "TLS TRUST ANCHORS=/ca.pem",
                    "additional settings, line 1: TLS TRUST ANCHORS: the line names",
                ),
                ("TRUST_ANCHORS=/ca.pem", "additional settings, line 1: TRUST_ANCHORS: the line names"),
                // Fullwidth letters read as the letters they show.
                (
                    "\u{ff34}\u{ff2c}\u{ff33}\u{ff3f}\u{ff34}\u{ff32}\u{ff35}\u{ff33}\u{ff34}=/ca.pem",
                    "additional settings, line 1: \u{ff34}\u{ff2c}\u{ff33}\u{ff3f}\u{ff34}\u{ff32}\u{ff35}\u{ff33}\u{ff34}: the line names",
                ),
            ] {
                let configuration =
                    RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
                let error = match connector.open(&configuration) {
                    Ok(_) => panic!("{address} opened a link"),
                    Err(error) => error,
                };
                let LinkError::Unreachable(text) = &error else { panic!("{address}: {error:?}") };
                assert!(text.starts_with(expected), "{address} {settings:?}: {text}");
                assert!(text.ends_with("cannot be validated as asked; no connection is made"), "{text}");
                assert!(!text.contains("FED_INT_HEART:") && !text.contains("127.0.0.1"), "{text}");
            }
        }
        // An empty server name is not named: it cannot turn the validation off (4.2).
        let configuration = RtiConfiguration::new()
            .with_rti_address("tls://127.0.0.1:1")
            .with_additional_settings("TLS_X=1\nTLS_SERVER_NAME=");
        let Err(LinkError::Unreachable(text)) = connector.open(&configuration) else { panic!("not refused") };
        assert!(text.starts_with("additional settings, line 1: TLS_X: unknown setting"), "{text}");
        assert!(!text.contains("TLS_SERVER_NAME:") && !text.contains("line 2"), "{text}");
    }

    #[test]
    fn lines_that_cannot_turn_the_validation_off_do_not_stop_connect() {
        // An empty server name alone, or any unusable TLS line next to usable trust anchors: the link
        // is not refused before it tries (4.2). The attempt fails afterwards, on port 1 where nobody
        // listens, or first on the trust anchors file, which does not exist: the message names the
        // address either way.
        let options = FedProOptions { fed_timeout_connect: Duration::from_secs(2), ..FedProOptions::new() };
        let connector = FedProConnector::new(options);
        for address in ["tls://127.0.0.1:1", "wss://127.0.0.1:1/fedpro"] {
            for settings in [
                "TLS_SERVER_NAME=",
                "\u{feff}TLS_SERVER_NAME=",
                // Lines whose letters name trust anchors without being anchors: a usable server name, one
                // host name with nothing hidden behind it; the parts of a path.
                "TLS_SERVER_NAME=trust-anchor.example.com",
                "TLS_SERVER_NAME=rti.atlstrust.bank",
                "caPath=/etc/pki/trust/anchors/rti.pem",
                "logFile=C:\\pki\\tls\\trust\\anchors.log",
                "TLS_TRUST_ANCHORS=/ca.pem\nTLS_TRUST_ANCHOR=/other.pem",
                "TLS_TRUST_ANCHORS=/ca.pem\nTLS_VERIFY=strict\nTLS_SERVER_NAME=",
            ] {
                let configuration =
                    RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
                let Err(error) = connector.open(&configuration) else { panic!("{address} opened a link") };
                let LinkError::Unreachable(text) = &error else { panic!("{address}: {error:?}") };
                assert!(!text.contains("cannot be validated"), "{address} {settings:?}: {text}");
                assert!(text.contains("127.0.0.1:1"), "{address} {settings:?}: {text}");
            }
        }
    }
}
