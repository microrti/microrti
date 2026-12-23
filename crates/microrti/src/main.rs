//! The `microrti` binary: an HLA 4 RTI behind Federate Protocol listeners.

use std::fmt;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use clap::{Args, Parser, Subcommand};
use microrti::{
    LogControl, LogLevel, Rid, RidAdmin, RidAuthorization, RidListener, RtiServer, ServerError,
    ServerSettings, SettingSource,
};
use tracing::field::{Field, Visit};
use tracing::level_filters::LevelFilter;
use tracing::{debug, info, trace, warn};
use tracing_appender::non_blocking::{ErrorCounter, NonBlockingBuilder, WorkerGuard};
use tracing_log::{AsLog, LogTracer};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::field::RecordFields;
use tracing_subscriber::fmt::FormatFields;
use tracing_subscriber::fmt::format::{DefaultVisitor, Writer};

const ABOUT: &str = "MicroRTI: an HLA 4 Run-Time Infrastructure (IEEE Std 1516.1-2025)";

const LONG_ABOUT: &str = "\
microrti: an HLA 4 Run-Time Infrastructure (IEEE Std 1516.1-2025).

Hosts one RTI and serves federates over the standard HLA Federate Protocol: plain TCP, TLS 1.3,
WebSocket and secure WebSocket. Without any option it listens for TCP on 0.0.0.0:15164.

The settings come from a RID file in TOML (see microrti.example.toml for every key) and from the
options below, which take precedence over the file. The log goes to the standard error stream; when
nobody reads that stream, log lines are dropped rather than the federates kept waiting, and their number
is logged at shutdown (unless the stream is still blocked then: the RTI does not wait for it). The
addresses the RTI listens on are also printed to the standard output, one `listening on <address>` line
per listener. Ctrl-C or SIGTERM stops the RTI in an orderly way.";

const EXAMPLES: &str = "\
Examples:
  microrti                                   TCP on 0.0.0.0:15164, no authorization
  microrti --config /etc/microrti.toml       settings from a RID file
  microrti -l tcp://127.0.0.1:0              loopback only, port chosen by the system
  microrti -l tcp://0.0.0.0:15164 -l tls://0.0.0.0:15165 --tls-cert chain.pem --tls-key key.pem
  microrti -l wss://[::]:8443 --tls-self-signed
  microrti --authorization true --password-env RTI_PASSWORD
  microrti --save-directory saves            federation saves kept in files, across restarts
  microrti --fom-urls none                   no FOM module named by URL is read: federates send the content
  microrti --fom-url-directory /srv/foms     FOM modules named by file: URL read from this directory only
  microrti --admin-listen 127.0.0.1:15170    the HTTP administration API on the loopback interface
  microrti --admin-listen https://0.0.0.0:15170 --tls-self-signed --admin-token-file admin.token
  microrti check-config microrti.toml        validate a RID and print the effective settings

Environment:
  MICRORTI_CONFIG             the RID file, when --config gives none
  MICRORTI_TOKEN_DIRECTORY    the directory of the admin token that the RTI generates (see --admin-listen),
                              where microrti-cli looks for it too, instead of .microrti/tokens in the home
                              directory (microrti\\tokens in the local application data on Windows)
  RUST_LOG                    a log filter per module, in place of --log-level

A federate reaches the RTI with the RTI address tcp://HOST:15164 (or tls://, ws://, wss://).";

#[derive(Parser)]
#[command(name = "microrti", version, about = ABOUT, long_about = LONG_ABOUT, after_help = EXAMPLES)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
    #[command(flatten)]
    options: Options,
}

#[derive(Subcommand)]
enum Command {
    /// Start the RTI (the default when no command is given)
    Run,
    /// Validate a RID and print the effective settings, without starting anything
    CheckConfig {
        /// The RID file to check; the one given with --config when omitted
        file: Option<PathBuf>,
    },
}

/// The command line form of the RID settings. Every option overrides the same setting of the file.
#[derive(Args)]
struct Options {
    /// RID file (TOML); without it the defaults apply
    #[arg(short, long, global = true, value_name = "FILE", env = "MICRORTI_CONFIG")]
    config: Option<PathBuf>,

    /// Listen on this address instead of the listeners of the RID; may be given several times.
    /// TRANSPORT is tcp (default), tls, ws or wss; a missing port is the standard port of the
    /// transport (15164, 15165, 80, 443); port 0 lets the system choose
    #[arg(short, long = "listen", global = true, value_name = "[TRANSPORT://]IP[:PORT]")]
    listen: Vec<String>,

    /// Allow web pages of this origin (scheme://host[:port], as a browser sends it in Origin) to connect
    /// to the ws and wss listeners; may be given several times. A WebSocket handshake from another
    /// origin is refused; one without Origin (not a browser) is accepted [default: none]
    #[arg(long = "websocket-allowed-origin", global = true, value_name = "ORIGIN")]
    websocket_allowed_origins: Vec<String>,

    /// PEM file with the certificate chain of the tls and wss listeners (leaf certificate first)
    #[arg(long, global = true, value_name = "FILE", requires = "tls_key")]
    tls_cert: Option<PathBuf>,

    /// PEM file with the private key of the certificate
    #[arg(long, global = true, value_name = "FILE", requires = "tls_cert")]
    tls_key: Option<PathBuf>,

    /// Generate a self-signed certificate at start: encryption without authentication of the RTI
    #[arg(long, global = true, conflicts_with_all = ["tls_cert", "tls_key"])]
    tls_self_signed: bool,

    /// Connections in their TLS handshakes that one address may have on the tls and wss listeners; one more
    /// is served at once and the oldest of that address is dropped [default: 512]
    #[arg(long, global = true, value_name = "COUNT")]
    tls_handshakes_per_address: Option<u64>,

    /// RTI_TIMEOUT_HEART: a session whose federate was silent for this long becomes inactive and may
    /// be resumed [default: 180]
    #[arg(long, global = true, value_name = "SECONDS")]
    rti_timeout_heart: Option<f64>,

    /// RTI_TIMEOUT_PURGE: a session inactive for this long is purged and its federate lost
    /// [default: 600]
    #[arg(long, global = true, value_name = "SECONDS")]
    rti_timeout_purge: Option<f64>,

    /// Largest message accepted from a federate [default: 67108864]
    #[arg(long, global = true, value_name = "BYTES")]
    max_message_size: Option<u64>,

    /// Period of the RTI's wall-clock driven work [default: 100]
    #[arg(long, global = true, value_name = "MILLISECONDS")]
    tick_period_ms: Option<u64>,

    /// Write federation saves to files in this directory, created if missing, and restore them from
    /// there, also after a restart of the RTI; without it they are kept in memory and lost when the RTI
    /// stops
    #[arg(long, global = true, value_name = "DIRECTORY")]
    save_directory: Option<PathBuf>,

    /// Which FOM modules and MIMs that federates name by URL the RTI reads: all (every file:, http: and
    /// https: URL, wherever it leads; the proxy settings of the environment are not followed) or none
    /// (federates send their content). Restrict it when federates outside a trusted network can reach
    /// the RTI [default: all]
    #[arg(long, global = true, value_name = "all|none", conflicts_with = "fom_url_directory")]
    fom_urls: Option<String>,

    /// Read the FOM modules and MIMs that federates name by file: URL from this directory only (a
    /// relative URL is relative to it; nothing outside it is read, also through .. or a symbolic link);
    /// http: and https: URLs are then refused
    #[arg(long, global = true, value_name = "DIRECTORY")]
    fom_url_directory: Option<PathBuf>,

    /// Longest time the FOM modules one call names by URL may take, all of them together: the wait for
    /// a reader, the files, the connections and the downloads; at most 3600 [default: 30]
    #[arg(long, global = true, value_name = "SECONDS")]
    fom_url_timeout: Option<f64>,

    /// PEM file of the certificates that https: servers of FOM modules are verified against, instead of
    /// the trust store of the system
    #[arg(long, global = true, value_name = "FILE")]
    fom_url_root_certificates: Option<PathBuf>,

    /// What the MOM attribute HLAfederateHost, which every federate may read, says of the federates:
    /// addresses (the address of every federate), local (the name of this computer for the federates on
    /// it) or dns (also the names that the DNS gives the other computers) [default: addresses]
    #[arg(long, global = true, value_name = "addresses|local|dns")]
    federate_host_names: Option<String>,

    /// Require authorization (the HLAauthorizer with a global password) or switch it off
    #[arg(long, global = true, value_name = "true|false")]
    authorization: Option<bool>,

    /// Take the password from this environment variable
    #[arg(long, global = true, value_name = "VARIABLE", conflicts_with = "password_file")]
    password_env: Option<String>,

    /// Take the password from this file (the line end at its end is not part of the password)
    #[arg(long, global = true, value_name = "FILE")]
    password_file: Option<PathBuf>,

    /// error, warn, info, debug or trace [default: info]; RUST_LOG, when set, selects per module
    #[arg(long, global = true, value_name = "LEVEL")]
    log_level: Option<String>,

    /// Serve the HTTP administration API on this address: http://IP[:PORT], https://IP[:PORT] (with the
    /// certificate of the tls and wss listeners) or a bare IP[:PORT]; the default port is 15170. Without a
    /// token option it must be a loopback address: the RTI then generates an admin token at each start, in
    /// a file that only its user can read and whose path is in the log (microrti-cli finds it by itself).
    /// The file is in .microrti/tokens in the home directory (microrti\tokens in the local application data
    /// on Windows), or in the directory that the environment variable MICRORTI_TOKEN_DIRECTORY names
    /// [default: off]
    #[arg(long, global = true, value_name = "[http|https://]IP[:PORT]")]
    admin_listen: Option<String>,

    /// Take the token of the role admin of the administration API from this file
    #[arg(long, global = true, value_name = "FILE")]
    admin_token_file: Option<PathBuf>,

    /// Take the token of the role reader (read-only) of the administration API from this file
    #[arg(long, global = true, value_name = "FILE")]
    admin_reader_token_file: Option<PathBuf>,
}

impl Options {
    /// The options as a RID to lay over the file.
    fn into_rid(self) -> Rid {
        Rid {
            listeners: if self.listen.is_empty() {
                None
            } else {
                Some(self.listen.iter().map(|text| RidListener::from_url(text)).collect())
            },
            websocket_allowed_origins: if self.websocket_allowed_origins.is_empty() {
                None
            } else {
                Some(self.websocket_allowed_origins)
            },
            tls_certificate_chain: self.tls_cert,
            tls_private_key: self.tls_key,
            tls_self_signed: self.tls_self_signed.then_some(true),
            tls_handshakes_per_address: self.tls_handshakes_per_address,
            rti_timeout_heart: self.rti_timeout_heart,
            rti_timeout_purge: self.rti_timeout_purge,
            max_message_size: self.max_message_size,
            tick_period_ms: self.tick_period_ms,
            save_directory: self.save_directory,
            fom_urls: self.fom_urls,
            fom_url_directory: self.fom_url_directory,
            fom_url_timeout: self.fom_url_timeout,
            fom_url_root_certificates: self.fom_url_root_certificates,
            federate_host_names: self.federate_host_names,
            log_level: self.log_level,
            authorization: RidAuthorization {
                enabled: self.authorization,
                authorizer: None,
                password: None,
                password_env: self.password_env,
                password_file: self.password_file,
                federation_passwords: None,
            },
            admin: RidAdmin {
                listen: self.admin_listen,
                admin_token_file: self.admin_token_file,
                reader_token_file: self.admin_reader_token_file,
                ..RidAdmin::default()
            },
            ..Rid::default()
        }
    }
}

/// Exit status for settings that cannot be used.
const EXIT_SETTINGS: u8 = 2;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let command = cli.command.unwrap_or(Command::Run);
    let mut options = cli.options;
    let file = match &command {
        Command::CheckConfig { file: Some(file) } => Some(file.clone()),
        _ => options.config.take(),
    };
    let settings = match ServerSettings::load(file.as_deref(), options.into_rid()) {
        Ok(settings) => settings,
        Err(error) => {
            eprintln!("microrti: {error}");
            return ExitCode::from(EXIT_SETTINGS);
        }
    };
    match command {
        Command::CheckConfig { .. } => {
            // The start creates the save directory and writes in it: say now whether it can.
            if let Err(error) = settings.check_save_directory() {
                eprintln!("microrti: {error}");
                return ExitCode::from(EXIT_SETTINGS);
            }
            let origin =
                file.map_or_else(|| "defaults and options".to_owned(), |file| file.display().to_string());
            println!("# {origin}: the settings are valid. Effective settings:");
            print!("{settings}");
            // The directory the federates can read from, every symbolic link of its path resolved.
            if let Ok(policy) = settings.fom_url_policy()
                && let Some(directory) = policy.directory_path()
            {
                println!(
                    "# FOM modules and MIMs named by file: URL: only the regular files in {} are read",
                    directory.display()
                );
            }
            ExitCode::SUCCESS
        }
        Command::Run => match serve(settings) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("microrti: {error}");
                ExitCode::from(match error {
                    ServerError::Settings(_) => EXIT_SETTINGS,
                    _ => 1,
                })
            }
        },
    }
}

/// Lines of log waiting for the standard error stream. Beyond that, lines are dropped and counted: the
/// RTI never waits for its log.
const LOG_BUFFER_LINES: usize = 4096;

/// The log of the process: a thread of its own writes the lines to the standard error stream, so that a
/// stream nobody reads (a full pipe) costs log lines, never the service of the federates.
struct Log {
    lost: ErrorCounter,
    writer: WorkerGuard,
    /// The filter, which the administration API may change.
    filter: Arc<ReloadableFilter>,
}

/// The filter of the log, changed at run time through the administration API (`PUT /v1/server/log`).
struct ReloadableFilter {
    current: Mutex<String>,
    apply: Box<dyn Fn(EnvFilter) -> Result<(), String> + Send + Sync>,
}

impl LogControl for ReloadableFilter {
    fn filter(&self) -> String {
        self.current.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn set_filter(&self, filter: &str) -> Result<(), String> {
        let parsed = EnvFilter::builder().parse(filter).map_err(|error| error.to_string())?;
        (self.apply)(parsed)?;
        // The records of the crates that log with `log` follow the new filter too.
        log::set_max_level(LevelFilter::current().as_log());
        *self.current.lock().unwrap_or_else(PoisonError::into_inner) = filter.to_owned();
        Ok(())
    }
}

impl Log {
    /// Starts the log with `RUST_LOG` when it holds a filter, else with `level`; tells which.
    fn start(level: LogLevel) -> (Log, bool) {
        let (writer, guard) = NonBlockingBuilder::default()
            .lossy(true)
            .buffered_lines_limit(LOG_BUFFER_LINES)
            .thread_name("microrti-log")
            .finish(std::io::stderr());
        let lost = writer.error_counter();
        let from_environment =
            std::env::var("RUST_LOG").ok().filter(|text| EnvFilter::builder().parse(text).is_ok());
        let text = from_environment.clone().unwrap_or_else(|| level.as_str().to_owned());
        let filter = EnvFilter::builder().parse(&text).unwrap_or_else(|_| EnvFilter::new(level.as_str()));
        let builder = tracing_subscriber::fmt()
            .with_writer(writer)
            .with_ansi(std::io::stderr().is_terminal())
            .fmt_fields(PrintableFields)
            .with_env_filter(filter)
            .with_filter_reloading();
        let handle = builder.reload_handle();
        let subscriber = builder.finish();
        // Once per process, before anything logs: neither can be set already.
        let _ = tracing::subscriber::set_global_default(subscriber);
        if log::set_boxed_logger(Box::new(LogBridge(LogTracer::new()))).is_ok() {
            log::set_max_level(LevelFilter::current().as_log());
        }
        let filter = Arc::new(ReloadableFilter {
            current: Mutex::new(text),
            apply: Box::new(move |filter| handle.reload(filter).map_err(|error| error.to_string())),
        });
        (Log { lost, writer: guard, filter }, from_environment.is_some())
    }

    /// Reports the lines that were dropped, then lets the writer finish, for about a second at most. When
    /// the standard error stream is still blocked, that report is lost with the rest: the process does
    /// not wait for a reader.
    fn stop(self) {
        let lost = self.lost.dropped_lines();
        if lost == 0 {
            return;
        }
        warn!(lost, "log lines were dropped: the standard error stream was not read fast enough");
        if self.lost.dropped_lines() > lost {
            // The stream is still blocked: waiting for the writer is useless, and the library would say so
            // on the standard output.
            std::mem::forget(self.writer);
        }
    }
}

/// The message and the fields of an event, on one line of printable text. Federates choose much of what is
/// in the log (their names, those of the federation executions, what they put in a request): a character
/// that commands a terminal, or that ends the line and starts one that the RTI did not write, is shown as
/// its escape sequence (`\u{1b}`, `\n`). `tracing-subscriber` does it for the escape character of a message,
/// not for a field shown with `Display`, nor for the line ends. Nor is there a limit to the length of what
/// they choose: each field has one.
struct PrintableFields;

/// The longest text of a field, in octets.
const LONGEST_FIELD: usize = 1024;

/// Hands the fields of an event on, those that are too long cut.
struct Bounded<V>(V);

impl<V: Visit> Visit for Bounded<V> {
    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        let mut limited = Limited { text: String::new(), cut: false };
        let _ = fmt::Write::write_fmt(&mut limited, format_args!("{value:?}"));
        self.0.record_debug(field, &format_args!("{}{}", limited.text, if limited.cut { "…" } else { "" }));
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        // As the default formatting does: the message as it is, the other texts in quotes.
        if field.name() == "message" {
            self.record_debug(field, &format_args!("{value}"));
        } else {
            self.record_debug(field, &value);
        }
    }
}

/// Takes what is written to it up to [`LONGEST_FIELD`], and forgets the rest.
struct Limited {
    text: String,
    cut: bool,
}

impl fmt::Write for Limited {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        for character in text.chars() {
            if self.cut || self.text.len() + character.len_utf8() > LONGEST_FIELD {
                self.cut = true;
                break;
            }
            self.text.push(character);
        }
        Ok(())
    }
}

impl<'writer> FormatFields<'writer> for PrintableFields {
    fn format_fields<R: RecordFields>(&self, mut writer: Writer<'writer>, fields: R) -> fmt::Result {
        let mut text = String::new();
        fields.record(&mut Bounded(DefaultVisitor::new(Writer::new(&mut text), true)));
        for character in text.chars() {
            // The last two: separators that end a line, characters that change the direction of the text.
            if character.is_control()
                || matches!(character, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            {
                write!(writer, "{}", character.escape_default())?;
            } else {
                writer.write_char(character)?;
            }
        }
        Ok(())
    }
}

/// Hands the records of the crates that log with `log` to `tracing`, as [`LogTracer`] does, except those of
/// rustls, which go at `debug` whatever their level (its own `debug` and `trace` records at `trace`). Its
/// warnings are about TLS peers, whose failed handshakes `microrti-fedpro` reports itself with the address
/// of the peer, or harmless, such as the `user_canceled` alert some clients send before they close a
/// connection.
struct LogBridge(LogTracer);

impl log::Log for LogBridge {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        self.0.enabled(metadata)
    }

    fn log(&self, record: &log::Record<'_>) {
        let source = record.target();
        if source == "rustls" || source.starts_with("rustls::") {
            match record.level() {
                log::Level::Error | log::Level::Warn | log::Level::Info => {
                    debug!(target: "rustls", %source, "{}", record.args());
                }
                log::Level::Debug | log::Level::Trace => {
                    trace!(target: "rustls", %source, "{}", record.args())
                }
            }
        } else {
            self.0.log(record);
        }
    }

    fn flush(&self) {}
}

fn serve(mut settings: ServerSettings) -> Result<(), ServerError> {
    let (log, from_environment) = Log::start(settings.log_level);
    if from_environment {
        settings.provenance.set("log_level", SettingSource::Environment);
    }
    let served = serve_logged(settings, Arc::clone(&log.filter) as Arc<dyn LogControl>);
    log.stop();
    served
}

fn serve_logged(settings: ServerSettings, log_control: Arc<dyn LogControl>) -> Result<(), ServerError> {
    info!(version = env!("CARGO_PKG_VERSION"), "microrti starting");
    let server = RtiServer::start(settings)?;
    server.set_log_control(log_control);
    let (requests, stop_requests) = tokio::sync::mpsc::unbounded_channel();
    server.on_stop_request(move |grace| {
        let _ = requests.send(grace);
    });
    {
        // For scripts and tests that need the ports the system chose.
        let mut out = std::io::stdout().lock();
        for listener in server.listeners() {
            let _ = writeln!(out, "listening on {listener}");
        }
        if let Some(admin) = server.admin_listener() {
            let _ = writeln!(out, "listening on {admin}");
        }
        let _ = out.flush();
    }
    let signal = wait_for_signal(stop_requests)?;
    info!(signal, "shutdown requested");
    let status = server.status();
    server.shutdown();
    let totals = status.snapshot();
    info!(
        sessions = totals.sessions_opened,
        calls = totals.calls,
        callbacks = totals.callbacks,
        "microrti stopped"
    );
    Ok(())
}

/// Blocks until the process is asked to stop, by a signal or by the administration API (after the grace
/// period it asked for, which a signal cuts short); returns what asked.
fn wait_for_signal(
    mut stop_requests: tokio::sync::mpsc::UnboundedReceiver<Duration>,
) -> Result<&'static str, ServerError> {
    let failed =
        |error: std::io::Error| ServerError::Resources { what: "signal handler", reason: error.to_string() };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(failed)?;
    runtime.block_on(async {
        #[cfg(unix)]
        let signal = async {
            use tokio::signal::unix::{SignalKind, signal};
            let mut terminate = signal(SignalKind::terminate()).map_err(failed)?;
            tokio::select! {
                interrupted = tokio::signal::ctrl_c() => interrupted.map(|()| "SIGINT").map_err(failed),
                _ = terminate.recv() => Ok("SIGTERM"),
            }
        };
        #[cfg(not(unix))]
        let signal = async { tokio::signal::ctrl_c().await.map(|()| "Ctrl-C").map_err(failed) };
        tokio::pin!(signal);
        let grace = tokio::select! {
            signal = &mut signal => return signal,
            Some(grace) = stop_requests.recv() => grace,
        };
        info!(grace_seconds = grace.as_secs_f64(), "the administration API asks the RTI to stop");
        tokio::select! {
            signal = &mut signal => signal,
            () = tokio::time::sleep(grace) => Ok("administration API"),
        }
    })
}
