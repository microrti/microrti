//! What every tool of this crate does the same way: the connection options, the connection itself with
//! its queue of callbacks, creating and destroying a federation execution "if needed", signals, output
//! and exit codes.

use std::fmt::Display;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, ValueEnum};
use microrti_client::fedpro::{FedProConnector, FedProLink, FedProOptions, SCHEMES};
use microrti_client::{
    Callback, CallbackFn, CallbackModel, Connectors, Credentials, ExceptionKind, FomModule, LinkError,
    LinkFactory, RtiAmbassador, RtiConfiguration, RtiLink,
};

/// The RTI address used when `--rti` is not given: the default TCP port of the Federate Protocol.
pub const DEFAULT_RTI: &str = "tcp://localhost:15164";

/// Help text of `--rti`.
const RTI_HELP: &str = "Address of the RTI: tcp://HOST[:PORT], tls://HOST[:PORT], ws://HOST[:PORT][/PATH] or wss://HOST[:PORT][/PATH]";

/// Where the password of a tool comes from: the start of every password hint.
const PASSWORD_SOURCE: &str =
    "hint: the password comes from --password or from the environment variable MICRORTI_PASSWORD";

/// The words of a MicroRTI RTI that refuses credentials because it does not require authorization
/// (IEEE 1516.1-2025, 12.5).
const NO_AUTHORIZATION: &str = "not configured for authorization";

/// The words of a MicroRTI RTI that requires authorization and was given another password.
const WRONG_PASSWORD: &str = "wrong password";

/// The hint added to an `Unauthorized` Connect when a password was sent, chosen by the details of the
/// exception: an RTI without authorization refuses every password (IEEE 1516.1-2025, 12.5), one with
/// authorization refuses a wrong one. The details are free text: the words of MicroRTI are recognized,
/// and for another RTI the hint names both cases.
pub fn password_hint(details: &str) -> String {
    let advice = if details.contains(NO_AUTHORIZATION) {
        "this RTI does not require authorization and refuses every password (IEEE 1516.1-2025, 12.5), so \
         leave both out"
    } else if details.contains(WRONG_PASSWORD) {
        "this RTI requires authorization and does not accept that password"
    } else {
        "check it, or leave both out if the RTI does not require authorization: such an RTI refuses every \
         password (IEEE 1516.1-2025, 12.5)"
    };
    format!("{PASSWORD_SOURCE}; {advice}")
}

/// How long a tool waits for an answer of the RTI that comes as a callback.
pub const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);

/// The callback model of the Connect service (4.2), as a command line value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Model {
    /// Callbacks are delivered when the federate asks for them (Evoke Callback, 10.57).
    Evoked,
    /// Callbacks are delivered as they arrive, on a thread of the RTI ambassador.
    Immediate,
}

impl From<Model> for CallbackModel {
    fn from(model: Model) -> Self {
        match model {
            Model::Evoked => CallbackModel::Evoked,
            Model::Immediate => CallbackModel::Immediate,
        }
    }
}

/// The options that tell a tool how to reach the RTI.
#[derive(Args, Clone, Debug)]
pub struct ConnectOptions {
    /// Address of the RTI, in one of the forms of the Federate Protocol connectors of `microrti-client`.
    #[arg(long, global = true, value_name = "URL", default_value = DEFAULT_RTI, help = RTI_HELP)]
    pub rti: String,

    /// Password of the RTI, sent as HLAplainTextPassword credentials (use tls:// or wss://); an RTI that
    /// does not require authorization refuses any password
    #[arg(long, global = true, value_name = "PASSWORD", env = "MICRORTI_PASSWORD", hide_env_values = true)]
    pub password: Option<String>,

    /// PEM file with the certificates the RTI certificate must chain to (tls:// and wss://); without
    /// it the connection is encrypted but the RTI is not authenticated
    #[arg(long, global = true, value_name = "FILE")]
    pub tls_trust_anchors: Option<PathBuf>,

    /// Additional setting of the connection, for example FED_TIMEOUT_CONNECT=3 (may be repeated)
    #[arg(long = "setting", global = true, value_name = "KEY=VALUE")]
    pub settings: Vec<String>,
}

impl Default for ConnectOptions {
    fn default() -> Self {
        ConnectOptions::to(DEFAULT_RTI)
    }
}

impl ConnectOptions {
    /// Options for the RTI at `address`, without password, trust anchors and settings.
    pub fn to(address: impl Into<String>) -> Self {
        ConnectOptions { rti: address.into(), password: None, tls_trust_anchors: None, settings: Vec::new() }
    }

    /// The RTI configuration of the Connect service (4.2): the address plus one additional setting per
    /// line.
    pub fn configuration(&self) -> RtiConfiguration {
        let mut settings = String::new();
        if let Some(file) = &self.tls_trust_anchors {
            settings.push_str(&format!("TLS_TRUST_ANCHORS={}\n", file.display()));
        }
        for setting in &self.settings {
            settings.push_str(setting);
            settings.push('\n');
        }
        RtiConfiguration::new().with_rti_address(self.rti.clone()).with_additional_settings(settings)
    }

    /// Connects to the RTI over the network. The link is watched: after a signal, [`shutdown_flag`]
    /// tells an RTI that cannot be reached from one that is only slow.
    pub fn connect(&self, model: CallbackModel) -> Result<Session> {
        let mut connectors = Connectors::new();
        for scheme in SCHEMES {
            connectors.register(scheme, WatchedConnector::default());
        }
        connectors.register_default(WatchedConnector::default());
        self.connect_with(RtiAmbassador::with_connectors(connectors), model)
    }

    /// Connects the given ambassador, for example one of an embedded RTI.
    pub fn connect_with(&self, rti: RtiAmbassador, model: CallbackModel) -> Result<Session> {
        let (sender, callbacks) = mpsc::channel();
        let federate = CallbackFn::new(move |callback: Callback| {
            // The receiver only goes away when the tool is ending: nobody is left to tell.
            let _ = sender.send(callback);
            Ok(())
        });
        let configuration = self.configuration();
        // The RTI connects in spite of a setting it cannot parse (4.2) and says so in its result; a tool
        // rather refuses a typing error of its command line, before it connects.
        FedProOptions::new()
            .apply_settings(configuration.additional_settings())
            .map_err(|error| anyhow!("unusable --setting: {error}"))?;
        let connected = match &self.password {
            Some(password) => rti.connect_with_configuration_and_credentials(
                federate,
                model,
                &configuration,
                &Credentials::plain_text_password(password),
            ),
            None => rti.connect_with_configuration(federate, model, &configuration),
        };
        match connected {
            Ok(_) => Ok(Session { rti, callbacks, model }),
            // An RTI without authorization refuses credentials (IEEE 1516.1-2025, 12.5): a password left
            // in the environment is the usual reason, and the error alone does not say where it came from.
            Err(error) if error.kind == ExceptionKind::Unauthorized && self.password.is_some() => {
                let hint = password_hint(&error.message);
                Err(anyhow!("cannot connect to the RTI at {}: {error}\n{hint}", self.rti))
            }
            Err(error) => Err(anyhow!(error).context(format!("cannot connect to the RTI at {}", self.rti))),
        }
    }
}

/// A connection to the RTI: the RTI ambassador and the callbacks it has received, in order.
///
/// The federate ambassador of a session only queues the callbacks. The tool takes them with
/// [`Session::next_callback`] on its own thread, where it is free to invoke any service, and the same
/// code serves both callback models.
pub struct Session {
    /// The RTI ambassador of the connection.
    pub rti: RtiAmbassador,
    callbacks: Receiver<Callback>,
    model: CallbackModel,
}

impl Session {
    /// The callback model chosen at Connect.
    pub fn model(&self) -> CallbackModel {
        self.model
    }

    /// The next callback, waiting for one for at most `wait`. A lost connection (4.4) is an error, and so
    /// is Federate Resigned (4.13): [`ResignedByRti`].
    pub fn next_callback(&self, wait: Duration) -> Result<Option<Callback>> {
        let mut next = self.callbacks.try_recv().ok();
        if next.is_none() {
            next = match self.model {
                CallbackModel::Evoked => {
                    self.rti.evoke_callback(wait).context("Evoke Callback")?;
                    self.callbacks.try_recv().ok()
                }
                CallbackModel::Immediate => self.callbacks.recv_timeout(wait).ok(),
            };
        }
        match next {
            Some(Callback::ConnectionLost { fault_description }) => {
                bail!("the connection to the RTI is lost: {fault_description}")
            }
            Some(Callback::FederateResigned { reason_for_resign_description }) => {
                Err(ResignedByRti { reason: reason_for_resign_description }.into())
            }
            other => Ok(other),
        }
    }

    /// Ends the work of a tool on this session: disconnects (4.3) and returns `outcome`.
    ///
    /// * After `Ok`, a failure to disconnect is the error.
    /// * After the RTI resigned the federate (4.13), it is still connected: it disconnects, and the error
    ///   says why it ended. A call the federate made before it took the callback fails with
    ///   `FederateNotExecutionMember`; when the notice is waiting among the callbacks, the error is the
    ///   notice.
    /// * After another failure, the connection may be gone: the error is returned as it is.
    pub fn end<T>(self, outcome: Result<T>) -> Result<T> {
        match outcome {
            Ok(value) => {
                self.disconnect()?;
                Ok(value)
            }
            Err(error) => {
                let notice = if error.downcast_ref::<ResignedByRti>().is_some() {
                    Ok(error)
                } else if not_a_member(&error) {
                    self.resign_notice().map(anyhow::Error::from).ok_or(error)
                } else {
                    Err(error)
                };
                match notice {
                    Ok(resigned) => {
                        // The federate leaves anyway; the reason it ends is what matters.
                        let _ = self.disconnect();
                        Err(resigned)
                    }
                    Err(error) => Err(error),
                }
            }
        }
    }

    /// The Federate Resigned notice among the callbacks not taken yet, if there is one. The other
    /// callbacks are dropped: the federate is no longer joined.
    fn resign_notice(&self) -> Option<ResignedByRti> {
        let deadline = Instant::now() + RESIGN_NOTICE_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.next_callback(left) {
                Err(error) => return error.downcast::<ResignedByRti>().ok(),
                Ok(_) if left.is_zero() => return None,
                Ok(_) => {}
            }
        }
    }

    /// Waits for the callback `pick` accepts and returns what it makes of it. Other callbacks are
    /// dropped. Fails when nothing suitable came within `timeout`.
    pub fn wait_for<T>(
        &self,
        what: &str,
        timeout: Duration,
        mut pick: impl FnMut(&Callback) -> Option<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                bail!("the RTI did not answer within {} s: no {what}", timeout.as_secs_f32());
            }
            if let Some(callback) = self.next_callback(left.min(Duration::from_millis(100)))?
                && let Some(found) = pick(&callback)
            {
                return Ok(found);
            }
        }
    }

    /// Creates the federation execution unless it exists (4.5). Returns whether it was created.
    pub fn create_federation_if_needed(&self, federation: &str, module: &FomModule) -> Result<bool> {
        match self.rti.create_federation_execution(federation, module) {
            Ok(()) => Ok(true),
            Err(error) if error.kind == ExceptionKind::FederationExecutionAlreadyExists => Ok(false),
            Err(error) => {
                Err(anyhow!(error).context(format!("cannot create federation execution {federation}")))
            }
        }
    }

    /// Destroys the federation execution when no federate is joined any more (4.6). Returns whether it
    /// was destroyed; other federates still joined, or somebody else having destroyed it, is no error.
    pub fn destroy_federation_if_last(&self, federation: &str) -> Result<bool> {
        match self.rti.destroy_federation_execution(federation) {
            Ok(()) => Ok(true),
            Err(error)
                if matches!(
                    error.kind,
                    ExceptionKind::FederatesCurrentlyJoined | ExceptionKind::FederationExecutionDoesNotExist
                ) =>
            {
                Ok(false)
            }
            Err(error) => {
                Err(anyhow!(error).context(format!("cannot destroy federation execution {federation}")))
            }
        }
    }

    /// Disconnects from the RTI (4.3).
    pub fn disconnect(self) -> Result<()> {
        self.rti.disconnect().context("Disconnect")
    }
}

/// How long [`Session::end`] waits for the notice of a resignation that a failed call revealed: the RTI
/// sends the notice when it resigns the federate, before it answers any later call.
const RESIGN_NOTICE_WAIT: Duration = Duration::from_millis(500);

/// Whether a failure is the exception `FederateNotExecutionMember`.
fn not_a_member(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause
            .downcast_ref::<microrti_client::RtiError>()
            .is_some_and(|error| error.kind == ExceptionKind::FederateNotExecutionMember)
    })
}

/// The RTI resigned the federate of a [`Session`] with Federate Resigned (IEEE 1516.1-2025, 4.13): the
/// MOM interaction `HLAresignFederationExecution` did it, or the administrator of the RTI. The federate is
/// no longer joined but stays connected; [`Session::end`] disconnects it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResignedByRti {
    /// The reason the RTI gave.
    pub reason: String,
}

impl std::fmt::Display for ResignedByRti {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the RTI resigned this federate from its federation execution (Federate Resigned, 4.13)")?;
        if !self.reason.is_empty() {
            write!(f, ": {}", self.reason)?;
        }
        Ok(())
    }
}

impl std::error::Error for ResignedByRti {}

/// The Federate Protocol links the tools of this process opened with [`ConnectOptions::connect`].
static LINKS: Mutex<Vec<Weak<FedProLink>>> = Mutex::new(Vec::new());

/// Number of connections [`ConnectOptions::connect`] is establishing.
static CONNECTING: AtomicUsize = AtomicUsize::new(0);

/// The connector of [`ConnectOptions::connect`]: the default one, which also keeps the links it opens in
/// [`LINKS`].
#[derive(Default)]
struct WatchedConnector(FedProConnector);

impl LinkFactory for WatchedConnector {
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        struct Connecting;
        impl Drop for Connecting {
            fn drop(&mut self) {
                CONNECTING.fetch_sub(1, Ordering::SeqCst);
            }
        }
        CONNECTING.fetch_add(1, Ordering::SeqCst);
        let _connecting = Connecting;
        let link = Arc::new(self.0.open_link(configuration)?);
        let mut links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
        links.retain(|link| link.strong_count() > 0);
        links.push(Arc::downgrade(&link));
        Ok(link)
    }
}

/// True while a connection to the RTI is being established (nothing has been joined yet), or while the
/// session of a link of [`LINKS`] waits to be resumed: its connection broke (the RTI is gone, or the
/// network) or the RTI stayed silent for `FED_TIMEOUT_HEART` (Table 32).
fn rti_out_of_reach() -> bool {
    if CONNECTING.load(Ordering::SeqCst) > 0 {
        return true;
    }
    let links = LINKS.lock().unwrap_or_else(PoisonError::into_inner);
    links.iter().filter_map(Weak::upgrade).any(|link| link.is_reconnecting())
}

/// How long a tool goes on trying to leave, after the signal that asked it to stop, while its RTI cannot
/// be reached.
///
/// Leaving needs the RTI. When the connection to the RTI breaks, the session waits to be resumed for up
/// to `FED_TIMEOUT_RECONNECT` (ten minutes by default, Table 32), and every service invocation waits with
/// it: a federate whose RTI has gone away would sit there for that long. An RTI that answers, however
/// slowly, is waited for.
pub const LEAVE_GRACE: Duration = Duration::from_secs(2);

/// How often the grace of [`shutdown_flag`] looks at the sessions.
const REACH_POLL: Duration = Duration::from_millis(50);

/// Installs the handler of SIGINT (Ctrl-C), SIGTERM and SIGHUP and returns the flag that the first signal
/// sets: the tool sees it and leaves in an orderly way. A process can do this once.
///
/// When leaving does not end, the process quits without waiting for the RTI any longer, with a message
/// on the standard error and exit status 1: at once on a second signal and, when `grace` is given (see
/// [`LEAVE_GRACE`]), once the RTI has been out of reach for `grace` since the first one: the session of
/// a connection made by [`ConnectOptions::connect`] waits to be resumed, or Connect has not got through
/// yet. An RTI that answers, however slowly, is waited for: the federate resigns. An RTI that went
/// silent without closing the connection is out of reach only after `FED_TIMEOUT_HEART` (three minutes
/// by default, Table 32), when the session starts to be resumed. A federate that quits has not resigned;
/// an RTI that is still there treats it as lost once it purges the session (4.1.6).
pub fn shutdown_flag(program: &'static str, grace: Option<Duration>) -> Result<Arc<AtomicBool>> {
    let flag = Arc::new(AtomicBool::new(false));
    let raised = Arc::clone(&flag);
    let mut signals = 0u32;
    ctrlc::set_handler(move || {
        signals += 1;
        if signals > 1 {
            quit(program, "second signal");
        }
        raised.store(true, Ordering::SeqCst);
        if let Some(grace) = grace {
            std::thread::spawn(move || {
                let mut out_of_reach_since: Option<Instant> = None;
                loop {
                    std::thread::sleep(REACH_POLL);
                    if !rti_out_of_reach() {
                        out_of_reach_since = None;
                    } else if out_of_reach_since.get_or_insert_with(Instant::now).elapsed() >= grace {
                        let seconds = grace.as_secs_f64();
                        quit(
                            program,
                            &format!("the RTI could not be reached for {seconds} s after the signal"),
                        );
                    }
                }
            });
        }
    })
    .context("cannot install the signal handler")?;
    Ok(flag)
}

/// Ends the process from the signal handler: the main thread may be waiting for the RTI.
fn quit(program: &str, why: &str) -> ! {
    print_error(format!("{program}: {why}: quitting without waiting for the RTI"));
    std::process::exit(1)
}

/// Writes one line to the standard output and flushes it. A closed pipe (`tool | head -1`) is an error
/// the caller ends on, not a panic.
pub fn print_line(line: impl Display) -> Result<()> {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").and_then(|()| out.flush()).context("cannot write to the standard output")
}

/// Writes one line to the standard error. Unlike `eprintln!` it does not panic when nobody reads the
/// standard error any more (`tool 2>&1 | head -1`): the line is lost, which is all that can be done.
pub fn print_error(line: impl Display) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{line}").and_then(|()| err.flush());
}

/// Ends a tool: exit status 0, or the error chain on the standard error and exit status 1. (Exit status 2
/// is a wrong command line, reported by the argument parser.)
pub fn finish(program: &str, outcome: Result<()>) -> ExitCode {
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            print_error(format!("{program}: {error:#}"));
            ExitCode::FAILURE
        }
    }
}

/// A number with what it counts, in the singular for one: `1 object class`, `2 object classes`.
pub fn counted(count: impl Into<u64>, singular: &str, plural: &str) -> String {
    match count.into() {
        1 => format!("1 {singular}"),
        count => format!("{count} {plural}"),
    }
}

/// Octets as lower-case hexadecimal digits.
pub fn hex(octets: &[u8]) -> String {
    octets.iter().map(|octet| format!("{octet:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_agree_with_their_noun() {
        assert_eq!(counted(0u32, "object class", "object classes"), "0 object classes");
        assert_eq!(counted(1u32, "object class", "object classes"), "1 object class");
        assert_eq!(counted(2u64, "reflect", "reflects"), "2 reflects");
        assert_eq!(counted(1u64, "parameter", "parameters"), "1 parameter");
    }

    #[test]
    fn the_password_hint_fits_what_the_rti_said() {
        let without =
            password_hint("this RTI is not configured for authorization but credentials were supplied");
        let wrong = password_hint("wrong password");
        let other = password_hint("access denied");
        for hint in [&without, &wrong, &other] {
            assert!(
                hint.starts_with(
                    "hint: the password comes from --password or from the environment variable \
                 MICRORTI_PASSWORD; "
                ),
                "{hint}"
            );
        }
        assert!(
            without.ends_with(
                "does not require authorization and refuses every password (IEEE \
             1516.1-2025, 12.5), so leave both out"
            ),
            "{without}"
        );
        assert!(wrong.ends_with("requires authorization and does not accept that password"), "{wrong}");
        assert!(!wrong.contains("12.5") && !wrong.contains("leave both out"), "{wrong}");
        // Another RTI: both cases.
        assert!(other.contains("check it") && other.contains("12.5"), "{other}");
    }
}
