//! What every tool of this crate does the same way: the connection options, the connection itself with
//! its queue of callbacks, creating and destroying a federation execution "if needed", signals, output
//! and exit codes.

use std::fmt::Display;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use clap::{Args, ValueEnum};
use microrti_client::fedpro::FedProOptions;
use microrti_client::{
    Callback, CallbackFn, CallbackModel, Credentials, ExceptionKind, FomModule, RtiAmbassador,
    RtiConfiguration,
};

/// The RTI address used when `--rti` is not given: the default TCP port of the Federate Protocol.
pub const DEFAULT_RTI: &str = "tcp://localhost:15164";

/// Help text of `--rti`.
const RTI_HELP: &str = "Address of the RTI: tcp://HOST[:PORT], tls://HOST[:PORT], ws://HOST[:PORT][/PATH] or wss://HOST[:PORT][/PATH]";

/// Added to an `Unauthorized` Connect when a password was sent.
pub const PASSWORD_HINT: &str = "hint: the password comes from --password or from the environment variable \
     MICRORTI_PASSWORD; an RTI that does not require authorization refuses every password (IEEE \
     1516.1-2025, 12.5), so leave both out for such an RTI";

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

    /// Connects to the RTI over the network.
    pub fn connect(&self, model: CallbackModel) -> Result<Session> {
        self.connect_with(RtiAmbassador::new(), model)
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
                Err(anyhow!("cannot connect to the RTI at {}: {error}\n{PASSWORD_HINT}", self.rti))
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

    /// The next callback, waiting for one for at most `wait`. A lost connection (4.4) is an error.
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
            other => Ok(other),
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

/// How long a tool may take to leave the federation execution and disconnect after the signal that asked
/// it to stop.
///
/// Leaving needs the RTI. When the connection to the RTI breaks, the session waits to be resumed for up
/// to `FED_TIMEOUT_RECONNECT` (ten minutes by default, Table 32), and every service invocation waits with
/// it: a federate whose RTI has gone away would sit there for that long.
pub const LEAVE_GRACE: Duration = Duration::from_secs(2);

/// Installs the handler of SIGINT (Ctrl-C), SIGTERM and SIGHUP and returns the flag that the first signal
/// sets: the tool sees it and leaves in an orderly way. A process can do this once.
///
/// When leaving does not end, the process quits without waiting for the RTI any longer, with a message
/// on the standard error and exit status 1: at once on a second signal, and `grace` after the first one
/// when `grace` is given (see [`LEAVE_GRACE`]). The federate has then not resigned; an RTI that is still
/// there treats it as lost once it purges the session (4.1.6).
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
                std::thread::sleep(grace);
                quit(program, &format!("still not done {} s after the signal", grace.as_secs_f64()));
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
}
