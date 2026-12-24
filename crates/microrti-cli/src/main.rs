//! `microrti-cli`: the administration and supervision tool of the MicroRTI server, a client of its
//! administration API.
// `microrti_cli::output` is the one place that writes there.
#![warn(clippy::print_stdout, clippy::print_stderr)]

mod browser;
mod commands;
mod describe;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::error::ErrorKind;
use clap::{Args, Parser, Subcommand, ValueEnum};
use microrti_cli::admin::client::DEFAULT_URL;
use microrti_cli::admin::{Exit, Failure};
use microrti_cli::output::{print_error_lines, printable};
use microrti_cli::update::UpdateCheck;

const ABOUT: &str = "Administration and supervision of a MicroRTI server, through its administration API";

const LONG_ABOUT: &str = "\
Administration and supervision of a MicroRTI server (HLA 4, IEEE 1516.1-2025), through the
administration API of the server: an HTTP listener that the RID turns on ([admin] listen, or
--admin-listen). The tool reads the state of the server, its sessions, federation executions and
federates, follows its event log and the traffic of a federation, and runs a few actions. It never
joins a federation and cannot slow one down: what it reads is a snapshot taken by the server.

  server       identity, settings, environment, authorization, log filter, dump, shutdown
  health       whether the API answers (exit status 0 or 5)
  events       the event log of the server; --follow streams new events
  sessions     the Federate Protocol sessions; close one
  federations  the federation executions
  federation   one federation: details, FOM and modules, time, sync points, objects, lost federates,
               join diagnosis, live traffic (watch); destroy
  federates    the federates of a federation
  federate     one federate: details, declarations, DDM, known objects, performance, exceptions,
               trace; resign
  trace-rules  which federates the server traces from the moment they join
  page         open the administration page of the server in a browser, signed in
  ping         how fast the API answers; --fedpro checks a Federate Protocol listener instead
  api          call any operation of the API (METHOD PATH) and print the answer
  describe     every command, argument and option, and the OpenAPI document of the API, as JSON

The API in a few words: everything is under /v1 of --rti (GET /healthz needs no token). A JSON
answer is {\"as_of\": ..., \"revision\": ..., \"data\": ...}; a list is {\"items\", \"next_cursor\", \"total\"};
an error is {\"error\": {\"code\", \"message\", \"hint\", \"command\"}}. Federations are named, every
other object is addressed by its numeric handle. Attribute and parameter values are
{\"raw\", \"decoded\", \"error\"}: the text output shows them decoded by their FOM data type.
`microrti-cli describe` prints the OpenAPI document of the server.

OUTPUT. Text by default: aligned tables for lists, `key: value` blocks for records. With --json (or
MICRORTI_CLI_FORMAT=json) the standard output is the `data` of the API unchanged, on one line; a
stream or a repeated poll prints one JSON object per line. Commands that list follow every page,
except `events` and `federation objects`, which show one page (--limit, --cursor).

Names and messages come from federates and servers. In text, the characters that a terminal obeys
(the control characters, and those of Unicode that change the direction of writing) are written
out, as in \\u001b, so that none of them acts on the terminal. JSON itself writes out those below
U+0020 only: with --json, the others go out as they came.

ERRORS. On the standard error: `microrti-cli: <message>`, then `hint: <hint>` and `command:
<command>` when there are some. With --json, the error object of the API, {\"error\": {...}}, on one
line instead; failures found by the tool use the same shape with the codes usage, unreachable,
invalid_response, io, unauthorized and fedpro_error.

EXIT STATUS.
  0  success
  1  failure: server error, unreadable answer, output not written
  2  bad command line, or a value the API refused (bad_request, invalid_parameter)
  3  not found (not_found, federation_not_found, federate_not_found, object_not_found, ...)
  4  refused (unauthenticated, forbidden, origin_not_allowed, host_not_allowed)
  5  the server cannot be reached, or the connection broke
  6  conflict (federates_currently_joined, conflict)

STREAMS. `events --follow`, `federation watch` and `federate trace` stream; `federation time
--follow` and `federate perf --follow` poll every --interval seconds. They stop after --seconds N,
after --count N records, at the end of the stream, or on Ctrl-C (or SIGTERM, SIGHUP), with exit
status 0. Without a bound they run until Ctrl-C. A second signal quits at once. Records the server
dropped because the reader was too slow are reported as {\"kind\": \"dropped\", \"count\": \"n\"}.

SECURITY. The server wants a bearer token: the reader token reads, the admin token also acts. The
token comes from --token-file FILE, else from the environment variable MICRORTI_TOKEN (the token
itself), else from the server: one whose settings give no token generates one and leaves it in a
file of its user, where the tool finds it when --rti is a loopback address or localhost. So the
user who runs a server needs no option on its host. The files are in ~/.microrti/tokens
(%LOCALAPPDATA%\\microrti\\tokens on Windows), or in the directory that the environment variable
MICRORTI_TOKEN_DIRECTORY names; a file that another user reads or could have put there is ignored.

`page` signs in to the administration page without the token: with a ticket, good once and for a
minute, in the address it opens.

A token is never put on the command line, never printed, and sent only to --rti (the client follows
no redirection); the one a server on this host generated goes to the address of that server and
nowhere else. Another host is reached through the proxy of the environment (ALL_PROXY, HTTPS_PROXY,
HTTP_PROXY, except for the hosts of NO_PROXY) when there is one; localhost and the loopback
addresses never are. So use https:// for a server that is not on this host: over http://, the
network and the proxy read the token.

Actions refuse to run without --yes: `server shutdown`, `sessions close`, `federation destroy`,
`federate resign`; the tool never prompts. A destroyed federation, a resigned federate or a closed
session cannot be brought back.

UPDATES. At a terminal, at most once a day, the tool asks GitHub for the latest release of MicroRTI
and says on the standard error when a newer one exists, with the command that updates it. It never
asks with --json, in a script (standard output or error not a terminal), when CI is set, or when
MICRORTI_NO_UPDATE_CHECK is set to anything but an empty string or 0.";

const EXAMPLES: &str = "\
Examples:
  microrti-cli health && echo the API answers
  microrti-cli federations list
  microrti-cli --json federation show Restaurant
  microrti-cli federates list Restaurant
  microrti-cli federate show Restaurant Waiter --by-name
  microrti-cli federation object Restaurant 101           # attribute values, decoded
  microrti-cli federation watch Restaurant --class Food.Drink --count 20 --json
  microrti-cli events --level warn --federation Restaurant
  microrti-cli events --follow --kind federate_joined,federate_lost --seconds 60
  microrti-cli federation time Restaurant --follow --interval 0.5 --count 10
  microrti-cli federate trace Restaurant 2 --services group:time_management --seconds 5
  microrti-cli --token-file admin.token federation destroy Restaurant --yes \\
      --force --resign-action cancel_then_delete_then_divest
  microrti-cli --rti https://rti.example:15170 --tls-trust-anchors ca.pem server info
  microrti-cli api GET '/v1/events?level=error&limit=5'
  microrti-cli page                                     # the administration page, in a browser
  microrti-cli ping --fedpro tcp://localhost:15164
  microrti-cli describe > microrti-cli.json             # for a program or an agent";

const EVENTS_HELP: &str = "\
The event log of the server, newest first (GET /v1/events): one page, --limit and --cursor for the
next ones. With --follow, the events that come next, as they come (GET /v1/events/stream), from
--since SEQ when the server still has it.

Kinds of events, with their level:
  server_started, server_stopping                       info
  session_opened, session_closed, session_resumed       info
  session_inactive, session_lost, connect_refused       warn
  tls_handshake_failed, protocol_error                  warn
  origin_refused                                        warn
  access_refused (a request the API refused)            warn
  trace_limit_reached (the files of a trace rule)       warn
  federation_created, federation_destroyed              info
  federate_joined, federate_resigned                    info
  federate_lost                                         warn
  sync_point_registered, sync_point_synchronized        info
  fom_url_read                                          info
  fom_url_failed                                        warn
  save_requested, save_completed                        info
  restore_requested, restore_completed                  info
  save_failed, restore_failed                           warn
  service_exception (an exception raised to a call)     warn
  diagnostic_report (federation diagnose-join)          info
  log_filter_changed, admin_action                      info";

const WATCH_HELP: &str = "\
What the federates of a federation execution send, live, as the server accepted it (GET
/v1/federations/{f}/traffic/stream): Update Attribute Values, Send Interaction, Register Object
Instance and Delete Object Instance. The server decodes the values by the data types of the FOM;
the text output shows them decoded, --json prints the records as the server sends them, values as
{\"raw\", \"decoded\", \"error\"}. An instance deleted by the resign action of a federate, not by
Delete Object Instance, gives no record.

This replaces the old `monitor`: nothing joins the federation, nothing subscribes, and a slow
reader loses records (reported as dropped) instead of slowing the federation down.";

/// The command line.
#[derive(Parser, Debug)]
#[command(name = "microrti-cli", version, about = ABOUT, long_about = LONG_ABOUT, after_long_help = EXAMPLES)]
pub struct Cli {
    #[command(flatten)]
    pub global: Global,

    #[command(subcommand)]
    pub command: Command,
}

/// The options every command takes.
#[derive(Args, Debug, Clone)]
pub struct Global {
    /// URL of the administration API of the server: http://HOST:PORT or https://HOST:PORT ([admin]
    /// listen of its RID)
    #[arg(long, global = true, value_name = "URL", env = "MICRORTI_RTI", default_value = DEFAULT_URL)]
    pub rti: String,

    /// File that holds the bearer token, reader or admin [default: the token in the environment
    /// variable MICRORTI_TOKEN, else the one that a server on this host left for its user]
    #[arg(long, global = true, value_name = "FILE")]
    pub token_file: Option<PathBuf>,

    /// Print JSON: the data of the API unchanged, one object per line for streams (or set
    /// MICRORTI_CLI_FORMAT=json)
    #[arg(long, global = true)]
    pub json: bool,

    /// Seconds to wait for an answer (for a stream: for its start)
    #[arg(long, global = true, value_name = "SECONDS", default_value_t = 10.0)]
    pub timeout: f64,

    /// PEM file with the certificates the certificate of the server must chain to (https://, and
    /// tls:// or wss:// with ping --fedpro) [default: the trust store of the system for https://; with
    /// ping --fedpro the certificate is not verified]
    #[arg(long, global = true, value_name = "FILE", conflicts_with = "tls_insecure")]
    pub tls_trust_anchors: Option<PathBuf>,

    /// Accept any certificate of an https:// server: for self-signed certificates on test benches only
    #[arg(long, global = true)]
    pub tls_insecure: bool,
}

/// The commands.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// The server: identity, settings, environment, authorization, log filter, dump, shutdown
    #[command(subcommand)]
    Server(ServerCommand),
    /// Whether the administration API answers (GET /healthz): exit status 0, or 5 when it does not
    Health,
    /// The event log of the server, newest first (GET /v1/events); --follow streams new events
    #[command(long_about = EVENTS_HELP)]
    Events(EventsArgs),
    /// The Federate Protocol sessions of the server
    #[command(subcommand)]
    Sessions(SessionsCommand),
    /// The federation executions of the server
    #[command(subcommand)]
    Federations(FederationsCommand),
    /// One federation execution: details, FOM, time, sync points, objects, traffic; destroy
    #[command(subcommand)]
    Federation(FederationCommand),
    /// The federates joined to a federation execution
    #[command(subcommand)]
    Federates(FederatesCommand),
    /// One federate: details, declarations, DDM, objects, performance, exceptions, trace; resign
    #[command(subcommand)]
    Federate(FederateCommand),
    /// Which federates the server traces from the moment they join, until it stops
    #[command(subcommand)]
    TraceRules(TraceRulesCommand),
    /// Open the administration page of the server in a browser, signed in with the role of the token of
    /// this command (POST /v1/page/ticket). The address has a ticket in it, good once and for a minute;
    /// it is printed when no browser opens
    Page(PageArgs),
    /// How fast the API answers (GET /healthz and GET /v1/server); --fedpro checks a Federate
    /// Protocol listener instead
    Ping(PingArgs),
    /// Call any operation of the API and print its answer: the whole body, envelope included
    Api(ApiArgs),
    /// Every command, argument and option with its help, and the OpenAPI document of the API, as JSON
    Describe(DescribeArgs),
}

/// `server ...`
#[derive(Subcommand, Debug)]
pub enum ServerCommand {
    /// Name, version, listeners, counts, totals, log level (GET /v1/server)
    Info,
    /// Every effective setting with its source; passwords and tokens are redacted (GET
    /// /v1/server/settings)
    Settings,
    /// Host, process and build (GET /v1/server/environment); environment variables are never shown
    Env,
    /// Whether authorization is on, and which federations have a password of their own (GET
    /// /v1/server/authorization)
    Auth,
    /// Change the log filter of the server until it stops (PUT /v1/server/log; admin token)
    Log {
        /// The filter, in the syntax of RUST_LOG: info, debug, microrti_fedpro=trace,info
        filter: String,
    },
    /// The whole inspection view in one JSON document, for diagnosis (GET /v1/server/dump; admin
    /// token); the text output is that JSON, indented
    Dump,
    /// Stop the server as SIGTERM does (POST /v1/server/shutdown; admin token; needs --yes)
    Shutdown {
        /// Confirm the action
        #[arg(long)]
        yes: bool,
        /// Seconds the server gives its sessions before it stops [default: the choice of the server]
        #[arg(long, value_name = "SECONDS")]
        grace: Option<u64>,
    },
}

/// The level of an event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
pub enum Level {
    /// Information.
    Info,
    /// Something went wrong for a federate or a session.
    Warn,
    /// Something went wrong for the server.
    Error,
}

/// `events ...`
#[derive(Args, Debug)]
#[command(args_conflicts_with_subcommands = true)]
pub struct EventsArgs {
    #[command(subcommand)]
    pub command: Option<EventsCommand>,

    /// Only events of this level and above
    #[arg(long, value_enum)]
    pub level: Option<Level>,

    /// Only events of these kinds, comma-separated or repeated (the kinds are listed above)
    #[arg(long, value_name = "KIND", value_delimiter = ',')]
    pub kind: Vec<String>,

    /// Only events about this federation execution
    #[arg(long, value_name = "NAME")]
    pub federation: Option<String>,

    /// Only events about this federate: its handle, or its name with --by-name and --federation
    #[arg(long, value_name = "H")]
    pub federate: Option<String>,

    /// --federate is a federate name (looked up in --federation)
    #[arg(long, requires = "federate")]
    pub by_name: bool,

    /// Only events of this session (its id: 16 hex digits)
    #[arg(long, value_name = "ID", value_parser = session_id)]
    pub session: Option<String>,

    /// Only events about this host (an IP address)
    #[arg(long, value_name = "HOST")]
    pub host: Option<String>,

    /// Only events after this sequence number (with --follow: start from there while the server
    /// still has them)
    #[arg(long, value_name = "SEQ")]
    pub since: Option<u64>,

    /// Events in the page [default: 100, at most 1000, as the API decides]
    #[arg(long, value_name = "N", conflicts_with = "follow")]
    pub limit: Option<u32>,

    /// The page that follows the one whose next_cursor this is
    #[arg(long, value_name = "CURSOR", conflicts_with = "follow")]
    pub cursor: Option<String>,

    #[command(flatten)]
    pub follow: Follow,
}

/// `events show`
#[derive(Subcommand, Debug)]
pub enum EventsCommand {
    /// One event, by its sequence number (GET /v1/events/{seq})
    Show {
        /// The sequence number of the event
        seq: u64,
    },
}

/// `--follow` with its bounds.
#[derive(Args, Debug, Clone, Copy)]
pub struct Follow {
    /// Go on, printing new records as they come, until --seconds, --count or Ctrl-C
    #[arg(long)]
    pub follow: bool,

    /// With --follow: stop after this many seconds
    #[arg(long, value_name = "N", requires = "follow")]
    pub seconds: Option<f64>,

    /// With --follow: stop after this many records
    #[arg(long, value_name = "N", requires = "follow")]
    pub count: Option<u64>,
}

/// `sessions ...`
#[derive(Subcommand, Debug)]
pub enum SessionsCommand {
    /// The sessions, with their peer, state and federate (GET /v1/sessions)
    List {
        /// Only sessions from this host (an IP address)
        #[arg(long, value_name = "HOST")]
        host: Option<String>,
        /// Only sessions of federates joined to this federation execution
        #[arg(long, value_name = "NAME")]
        federation: Option<String>,
    },
    /// One session, with its counters, queue and configuration (GET /v1/sessions/{id})
    Show {
        /// The session id: 16 hex digits, as `sessions list` gives it
        #[arg(value_parser = session_id)]
        id: String,
    },
    /// End a session as RTI_TIMEOUT_PURGE would: a federate still joined is lost (DELETE
    /// /v1/sessions/{id}; admin token; needs --yes)
    Close {
        /// The session id: 16 hex digits, as `sessions list` gives it
        #[arg(value_parser = session_id)]
        id: String,
        /// Confirm the action
        #[arg(long)]
        yes: bool,
    },
}

/// `federations ...`
#[derive(Subcommand, Debug)]
pub enum FederationsCommand {
    /// The federation executions, with their time representation and number of federates (GET
    /// /v1/federations)
    List,
}

/// The resign actions of Resign Federation Execution (4.12).
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "snake_case")]
pub enum ResignAction {
    /// Divest every attribute the federate owns.
    UnconditionallyDivestAttributes,
    /// Delete the objects the federate may delete.
    DeleteObjects,
    /// Cancel the pending ownership acquisitions.
    CancelPendingOwnershipAcquisitions,
    /// Delete the objects, then divest the rest.
    DeleteObjectsThenDivest,
    /// Cancel the acquisitions, delete the objects, then divest the rest.
    CancelThenDeleteThenDivest,
    /// Nothing.
    NoAction,
}

/// The kinds of records of the traffic stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum TrafficKind {
    /// Update Attribute Values.
    Update,
    /// Send Interaction.
    Interaction,
    /// Send Directed Interaction: an interaction sent to one object instance.
    #[value(name = "directed_interaction")]
    DirectedInteraction,
    /// Register Object Instance.
    Register,
    /// Delete Object Instance.
    Delete,
}

/// `federation ...`
#[derive(Subcommand, Debug)]
pub enum FederationCommand {
    /// Details: time representation, modules, switches, federates, save and restore state (GET
    /// /v1/federations/{f})
    Show {
        /// Name of the federation execution
        federation: String,
    },
    /// Destroy the federation execution (Destroy Federation Execution, 4.6; DELETE
    /// /v1/federations/{f}; admin token; needs --yes). With joined federates it is refused (exit
    /// status 6) unless --force resigns them first with --resign-action
    Destroy {
        /// Name of the federation execution
        federation: String,
        /// Confirm the action
        #[arg(long)]
        yes: bool,
        /// Resign every joined federate first, in handle order, with --resign-action
        #[arg(long, requires = "resign_action")]
        force: bool,
        /// With --force: the resign action of the federates (4.12)
        #[arg(long, value_enum, value_name = "ACTION", requires = "force")]
        resign_action: Option<ResignAction>,
    },
    /// The merged FDD: a tree of classes in text, the JSON of the API with --json, the XML document
    /// (the value of HLAcurrentFDD) with --xml (GET /v1/federations/{f}/fom)
    Fom {
        /// Name of the federation execution
        federation: String,
        /// The FDD as an XML document
        #[arg(long)]
        xml: bool,
        /// Write the document (XML, or the JSON of the API) to this file instead of the standard output
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// The FOM modules, with who brought them (GET /v1/federations/{f}/fom/modules)
    Modules {
        /// Name of the federation execution
        federation: String,
    },
    /// One FOM module, as the server received it (GET /v1/federations/{f}/fom/modules/{index})
    Module {
        /// Name of the federation execution
        federation: String,
        /// Index of the module, as `federation modules` gives it
        index: u32,
        /// Write the module to this file instead of the standard output
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Logical time of every joined federate: time, lookahead, GALT, LITS, pending request (GET
    /// /v1/federations/{f}/time)
    Time {
        /// Name of the federation execution
        federation: String,
        #[command(flatten)]
        follow: Follow,
        /// With --follow: seconds between two polls
        #[arg(long, value_name = "SECONDS", default_value_t = 1.0)]
        interval: f64,
    },
    /// Synchronization points, achieved and pending (GET /v1/federations/{f}/sync-points)
    SyncPoints {
        /// Name of the federation execution
        federation: String,
    },
    /// Object instances, one page (GET /v1/federations/{f}/objects)
    Objects {
        /// Name of the federation execution
        federation: String,
        /// Only instances of this object class (handle or qualified name), subclasses included
        #[arg(long, value_name = "C")]
        class: Option<String>,
        /// Only instances registered by this federate: its handle, or its name with --by-name; `rti` for
        /// the MOM instances the RTI registered
        #[arg(long, value_name = "H")]
        registered_by: Option<String>,
        /// --registered-by is a federate name
        #[arg(long, requires = "registered_by")]
        by_name: bool,
        /// Instances in the page [default: 100, at most 1000, as the API decides]
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
        /// The page that follows the one whose next_cursor this is
        #[arg(long, value_name = "CURSOR")]
        cursor: Option<String>,
    },
    /// One object instance: attributes with owner and last value, decoded, and the federates that
    /// know it (GET /v1/federations/{f}/objects/{o})
    Object {
        /// Name of the federation execution
        federation: String,
        /// Handle of the object instance
        object: u64,
    },
    /// Federates the server lost, with when and why (GET /v1/federations/{f}/lost-federates)
    Lost {
        /// Name of the federation execution
        federation: String,
    },
    /// Why a join may hang or fail: FOM URLs being read, save or restore in progress, authorization,
    /// last refusals (POST /v1/federations/{f}/diagnose-join)
    DiagnoseJoin {
        /// Name of the federation execution
        federation: String,
    },
    /// What the federates send, live and decoded: updates, interactions, registrations, deletions
    /// (GET /v1/federations/{f}/traffic/stream); runs until --seconds, --count or Ctrl-C
    #[command(long_about = WATCH_HELP)]
    Watch {
        /// Name of the federation execution
        federation: String,
        /// Only this class, by qualified name, subclasses included (may be repeated)
        #[arg(long, value_name = "C")]
        class: Vec<String>,
        /// Only these kinds of records, comma-separated or repeated
        #[arg(long, value_enum, value_name = "K", value_delimiter = ',')]
        kind: Vec<TrafficKind>,
        /// Stop after this many seconds
        #[arg(long, value_name = "N")]
        seconds: Option<f64>,
        /// Stop after this many records
        #[arg(long, value_name = "N")]
        count: Option<u64>,
    },
}

/// `federates ...`
#[derive(Subcommand, Debug)]
pub enum FederatesCommand {
    /// The joined federates, with type, host, session and time status (GET
    /// /v1/federations/{f}/federates)
    List {
        /// Name of the federation execution
        federation: String,
    },
}

/// A federate of a federation execution.
#[derive(Args, Debug, Clone)]
pub struct FederateRef {
    /// Name of the federation execution
    pub federation: String,

    /// The federate: its handle, or its name with --by-name
    #[arg(value_name = "H")]
    pub federate: String,

    /// H is a federate name
    #[arg(long)]
    pub by_name: bool,
}

/// The declaration scopes of `federate declarations`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Scope {
    /// The classes of the FOM modules.
    User,
    /// The classes of the MOM (HLAmanager).
    Mom,
    /// Both.
    All,
}

/// Where a trace goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Destination {
    /// To this command, live.
    Stream,
    /// To files of the server (its trace_directory).
    File,
    /// Both.
    Both,
}

/// `federate ...`
#[derive(Subcommand, Debug)]
pub enum FederateCommand {
    /// Details: peer, modules, MOM counters, time, switches, save and restore state, sync points (GET
    /// …/federates/{h})
    Show(FederateRef),
    /// What the federate publishes and subscribes (GET …/federates/{h}/declarations)
    Declarations {
        #[command(flatten)]
        at: FederateRef,
        /// The classes of the FOM modules (user), of the MOM (mom), or both
        #[arg(long, value_enum, default_value = "all")]
        scope: Scope,
    },
    /// Regions, subscriptions and update associations of data distribution management (GET
    /// …/federates/{h}/ddm)
    Ddm(FederateRef),
    /// The object instances the federate knows, with the attributes it owns (GET
    /// …/federates/{h}/known-objects)
    Objects(FederateRef),
    /// Calls and callbacks per second, callback response times and queue, measured by the server (GET
    /// …/federates/{h}/performance)
    Perf {
        #[command(flatten)]
        at: FederateRef,
        #[command(flatten)]
        follow: Follow,
        /// With --follow: seconds between two polls
        #[arg(long, value_name = "SECONDS", default_value_t = 1.0)]
        interval: f64,
    },
    /// The last exceptions raised to the calls of the federate, with a hint (GET
    /// …/federates/{h}/exceptions)
    Exceptions(FederateRef),
    /// Trace the calls and callbacks of the federate (PUT …/federates/{h}/trace, then GET
    /// …/trace/stream for a stream destination). With --to stream, the trace configuration in force
    /// before is put back when the command ends; --to file or both lasts until --off
    Trace {
        #[command(flatten)]
        at: FederateRef,
        /// Only these services, or groups such as group:time_management, comma-separated or repeated
        /// [default: every service]
        #[arg(long = "services", value_name = "S", value_delimiter = ',')]
        services: Vec<String>,
        /// Leave the callbacks out
        #[arg(long)]
        no_callbacks: bool,
        /// Where the trace goes
        #[arg(long = "to", value_enum, value_name = "DESTINATION", default_value = "stream")]
        to: Destination,
        /// Turn the trace of the federate off, and print the configuration
        #[arg(long, conflicts_with_all = ["services", "no_callbacks", "seconds", "count"])]
        off: bool,
        /// Stop the stream after this many seconds
        #[arg(long, value_name = "N")]
        seconds: Option<f64>,
        /// Stop the stream after this many records
        #[arg(long, value_name = "N")]
        count: Option<u64>,
    },
    /// Resign the federate (Resign Federation Execution, 4.12, as the MOM interaction
    /// HLAresignFederationExecution does; POST …/federates/{h}/resign; admin token; needs --yes).
    /// Its session stays connected
    Resign {
        #[command(flatten)]
        at: FederateRef,
        /// The resign action (4.12)
        #[arg(long, value_enum, value_name = "ACTION")]
        resign_action: ResignAction,
        /// Confirm the action
        #[arg(long)]
        yes: bool,
    },
}

/// `trace-rules ...`
#[derive(Subcommand, Debug)]
pub enum TraceRulesCommand {
    /// The rules, in the order they were added (GET /v1/trace-rules)
    List,
    /// Trace every federate that joins from now on and agrees with each of the options given, its Join
    /// Federation Execution included (POST /v1/trace-rules; admin token). Of several rules for one
    /// federate, the last one added counts; `federate trace` replaces it for that federate
    Add {
        /// Only federates that join this federation execution [default: any]
        #[arg(long, value_name = "NAME")]
        federation: Option<String>,
        /// Only the federate with this name [default: any]
        #[arg(long, value_name = "NAME")]
        federate_name: Option<String>,
        /// Only federates of this type [default: any]
        #[arg(long, value_name = "TYPE")]
        federate_type: Option<String>,
        /// Only these services, or groups such as group:time_management, comma-separated or repeated
        /// [default: every service]
        #[arg(long = "services", value_name = "S", value_delimiter = ',')]
        services: Vec<String>,
        /// Leave the callbacks out
        #[arg(long)]
        no_callbacks: bool,
        /// Where the trace goes: stream, to whoever follows the federate (federate trace) or looks at the
        /// last records; file, to files of the server, the same ones for all the federates of the rule
        #[arg(long = "to", value_enum, value_name = "DESTINATION", default_value = "stream")]
        to: Destination,
    },
    /// Remove a rule (DELETE /v1/trace-rules/{rule}; admin token). The federates it already traces
    /// stay traced
    Remove {
        /// The number of the rule, as `trace-rules list` gives it
        rule: u32,
    },
}

/// `page`
#[derive(Args, Debug)]
pub struct PageArgs {
    /// Print the address and open nothing: whoever opens it within the minute is signed in
    #[arg(long)]
    pub print: bool,
}

/// `ping`
#[derive(Args, Debug)]
pub struct PingArgs {
    /// Number of rounds
    #[arg(long, value_name = "N", default_value_t = 1)]
    pub count: u32,

    /// Check a Federate Protocol listener instead of the API: one session per round at this address
    /// (tcp://, tls://, ws:// or wss://), Connect and Disconnect, no join
    #[arg(long, value_name = "ADDRESS")]
    pub fedpro: Option<String>,

    /// With --fedpro: password sent as HLAplainTextPassword credentials; an RTI that does not require
    /// authorization refuses any password
    #[arg(long, value_name = "PASSWORD", env = "MICRORTI_PASSWORD", hide_env_values = true)]
    pub password: Option<String>,

    /// With --fedpro: additional setting of the connection, for example FED_TIMEOUT_CONNECT=3 (may be
    /// repeated) [default: FED_TIMEOUT_CONNECT is --timeout]
    #[arg(long = "setting", value_name = "KEY=VALUE", requires = "fedpro")]
    pub settings: Vec<String>,
}

/// `api`
#[derive(Args, Debug)]
pub struct ApiArgs {
    /// HTTP method: GET, POST, PUT or DELETE
    pub method: String,

    /// Path of the operation with its query string, from /v1 (or /healthz): /v1/events?level=warn
    pub path: String,

    /// Request body: JSON text, @FILE for a file, @- for the standard input
    #[arg(long, value_name = "JSON|@FILE")]
    pub data: Option<String>,

    /// For a stream (a path that ends with /stream): stop after this many seconds
    #[arg(long, value_name = "N")]
    pub seconds: Option<f64>,

    /// For a stream: stop after this many records
    #[arg(long, value_name = "N")]
    pub count: Option<u64>,
}

/// `describe`
#[derive(Args, Debug)]
pub struct DescribeArgs {
    /// Do not ask the server for its OpenAPI document
    #[arg(long)]
    pub offline: bool,
}

/// A session id: a 64-bit number written as 16 hex digits, given in lowercase as the API wants it.
fn session_id(text: &str) -> Result<String, String> {
    if text.len() == 16 && text.bytes().all(|octet| octet.is_ascii_hexdigit()) {
        Ok(text.to_ascii_lowercase())
    } else {
        Err("a session id is 16 hex digits, such as 5f0c2a9b13d4e877 (see `microrti-cli sessions list`)"
            .into())
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => return usage_error(printable_error(error)),
    };
    let json = match output_format(cli.global.json) {
        Ok(json) => json,
        Err(failure) => return commands::report(&failure, false),
    };
    let update = UpdateCheck::start(json);
    let outcome = commands::run(&cli, json);
    if let Some(notice) = update.finish() {
        print_error_lines(notice);
    }
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => commands::report(&failure, json),
    }
}

/// The environment variable that chooses the output format: `json` or `text`.
const FORMAT_VARIABLE: &str = "MICRORTI_CLI_FORMAT";

/// Whether the output is JSON: `--json`, or `MICRORTI_CLI_FORMAT=json`.
fn output_format(flag: bool) -> Result<bool, Failure> {
    if flag {
        return Ok(true);
    }
    match std::env::var(FORMAT_VARIABLE) {
        Err(_) => Ok(false),
        Ok(value) => match value.trim().to_ascii_lowercase().as_str() {
            "json" => Ok(true),
            "" | "text" => Ok(false),
            _ => Err(Failure::usage(format!("{FORMAT_VARIABLE}={value} is neither json nor text"))),
        },
    }
}

/// A command line the parser refused: its message, as JSON when JSON output is wanted, and exit status
/// 2; help and version are printed as asked.
fn usage_error(error: clap::Error) -> ExitCode {
    if matches!(error.kind(), ErrorKind::DisplayHelp | ErrorKind::DisplayVersion) {
        let _ = error.print();
        return ExitCode::SUCCESS;
    }
    let json =
        std::env::args_os().any(|argument| argument == "--json") || output_format(false).unwrap_or(false);
    if json && error.kind() != ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand {
        let message = error.render().to_string();
        let message = message.trim().trim_start_matches("error: ").to_owned();
        let failure =
            Failure::usage(message).with_hint("microrti-cli describe lists every command and option");
        return commands::report(&failure, true);
    }
    let _ = error.print();
    Exit::Usage.into()
}

/// The same error of the parser with the words of the command line as a terminal shows them. The parser
/// repeats them, and a script may have taken one from the name of a federate.
fn printable_error(error: clap::Error) -> clap::Error {
    let words = std::env::args_os().map(|word| printable(&word.to_string_lossy()).into_owned());
    Cli::try_parse_from(words).err().unwrap_or(error)
}
