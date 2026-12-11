//! What every command does: the request to the API and the output, text or JSON.

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use clap::ValueEnum;
use microrti_cli::admin::client::{accept, encode};
use microrti_cli::admin::failure::codes;
use microrti_cli::admin::stream::{self, Bounds, Flow};
use microrti_cli::admin::text::{self, Column, column};
use microrti_cli::admin::{AdminClient, ClientOptions, Envelope, Exit, Failure, Node, Query, Token};
use microrti_cli::output::{
    print_document, print_error, print_error_json, print_json, print_line, print_lines,
};
use microrti_cli::session::{ConnectOptions, password_hint, shutdown_flag};
use microrti_client::fedpro::FedProOptions;
use microrti_client::{CallbackModel, Credentials, ExceptionKind, NullFederateAmbassador, RtiAmbassador};

use crate::{
    ApiArgs, Cli, Command, Destination, EventsArgs, EventsCommand, FederateCommand, FederateRef,
    FederatesCommand, FederationCommand, FederationsCommand, Follow, Global, Level, PageArgs, PingArgs,
    ServerCommand, SessionsCommand, TraceRulesCommand,
};

/// The environment variable with the bearer token itself.
pub const TOKEN_VARIABLE: &str = "MICRORTI_TOKEN";

/// The environment variable with the password of `ping --fedpro`.
pub const PASSWORD_VARIABLE: &str = "MICRORTI_PASSWORD";

/// Runs the command of `cli`; `json` is the output format.
pub fn run(cli: &Cli, json: bool) -> Result<(), Failure> {
    let out = Output { json };
    match &cli.command {
        Command::Server(command) => server(&client(&cli.global)?, out, command),
        Command::Health => health(&cli.global, out),
        Command::Events(arguments) => events(&client(&cli.global)?, out, arguments),
        Command::Sessions(command) => sessions(&client(&cli.global)?, out, command),
        Command::Federations(FederationsCommand::List) => {
            let list = client(&cli.global)?.get_all("/v1/federations", &Query::new())?;
            out.list(&list, FEDERATIONS, "no federation executions")
        }
        Command::Federation(command) => federation(&client(&cli.global)?, out, command),
        Command::Federates(FederatesCommand::List { federation }) => {
            let list = client(&cli.global)?.get_all(&federates_path(federation), &Query::new())?;
            out.list(&list, FEDERATES, &format!("no federates joined to {federation}"))
        }
        Command::Federate(command) => federate(&client(&cli.global)?, out, command),
        Command::TraceRules(command) => trace_rules(&client(&cli.global)?, out, command),
        Command::Page(arguments) => page(&client(&cli.global)?, out, arguments),
        Command::Ping(arguments) => match &arguments.fedpro {
            Some(address) => ping_fedpro(&cli.global, out, arguments, address),
            None => ping(&client(&cli.global)?, out, arguments.count),
        },
        Command::Api(arguments) => api(&client(&cli.global)?, out, arguments),
        Command::Describe(arguments) => {
            let client = if arguments.offline { None } else { Some(client(&cli.global)?) };
            crate::describe::describe(client.as_ref(), out)
        }
    }
}

/// Reports a failure on the standard error and gives its exit status.
pub fn report(failure: &Failure, json: bool) -> ExitCode {
    if json {
        print_error_json(failure.to_json().to_json());
    } else {
        print_error(format!("microrti-cli: {}", failure.message));
        if let Some(hint) = &failure.hint {
            print_error(format!("hint: {hint}"));
        }
        if let Some(command) = failure.command() {
            print_error(format!("command: {command}"));
        }
    }
    failure.exit.into()
}

/// The longest `--timeout`: an hour.
const LONGEST_TIMEOUT: Duration = Duration::from_secs(3600);

/// `--timeout`, positive and at most [`LONGEST_TIMEOUT`].
fn timeout(global: &Global) -> Result<Duration, Failure> {
    let timeout = seconds(global.timeout, "--timeout")?;
    if timeout > LONGEST_TIMEOUT {
        return Err(Failure::usage(format!("--timeout {} is longer than an hour", global.timeout)));
    }
    Ok(timeout)
}

/// The client of the API that `global` describes.
fn client(global: &Global) -> Result<AdminClient, Failure> {
    let timeout = timeout(global)?;
    let token = token(global)?;
    AdminClient::new(&ClientOptions {
        url: global.rti.clone(),
        token,
        timeout,
        trust_anchors: global.tls_trust_anchors.clone(),
        insecure: global.tls_insecure,
    })
}

/// The bearer token: from `--token-file`, else from [`TOKEN_VARIABLE`], else the one that a server on this
/// host left for its user.
fn token(global: &Global) -> Result<Token, Failure> {
    if let Some(file) = &global.token_file {
        let text = std::fs::read_to_string(file).map_err(|error| {
            Failure::usage(format!("cannot read the token file {}: {error}", file.display()))
        })?;
        let token = text.trim();
        if token.is_empty() {
            return Err(Failure::usage(format!("the token file {} is empty", file.display())));
        }
        return Ok(Token::Given {
            secret: token.to_owned(),
            source: format!("--token-file {}", file.display()),
        });
    }
    let variable = std::env::var(TOKEN_VARIABLE).unwrap_or_default();
    Ok(match variable.trim() {
        "" => Token::local(&global.rti),
        token => Token::Given { secret: token.to_owned(), source: TOKEN_VARIABLE.to_owned() },
    })
}

/// A positive number of seconds given as `option`.
fn seconds(value: f64, option: &str) -> Result<Duration, Failure> {
    match Duration::try_from_secs_f64(value) {
        Ok(duration) if !duration.is_zero() => Ok(duration),
        _ => Err(Failure::usage(format!("{option} {value} is not a positive number of seconds"))),
    }
}

/// The bounds of a stream from `--seconds` and `--count`.
fn bounds(seconds_option: Option<f64>, count: Option<u64>) -> Result<Bounds, Failure> {
    let seconds = seconds_option.map(|value| seconds(value, "--seconds")).transpose()?;
    Ok(Bounds { seconds, count })
}

/// The bounds as query parameters, so that the server ends the stream too.
fn push_bounds(query: &mut Query, bounds: Bounds) {
    query.push_opt("max_seconds", bounds.seconds.map(|seconds| seconds.as_secs_f64()));
    query.push_opt("max_records", bounds.count);
}

/// Refuses a destructive action without `--yes`.
fn confirm(yes: bool, action: &str) -> Result<(), Failure> {
    if yes {
        return Ok(());
    }
    Err(Failure::usage(format!("refusing to {action} without --yes")).with_hint(
        "this action cannot be undone: add --yes to confirm it (microrti-cli never asks questions)",
    ))
}

/// The flag that Ctrl-C, SIGTERM and SIGHUP raise; a second signal ends the process at once.
fn stop_flag() -> Result<Arc<AtomicBool>, Failure> {
    shutdown_flag("microrti-cli", None).map_err(|error| Failure::io(format!("{error:#}")))
}

/// The value of a `ValueEnum` as written on the command line and in the API.
fn name_of(value: impl ValueEnum) -> String {
    value.to_possible_value().map(|value| value.get_name().to_owned()).unwrap_or_default()
}

/// The output of a command.
#[derive(Clone, Copy, Debug)]
pub struct Output {
    /// JSON instead of text.
    pub json: bool,
}

impl Output {
    /// Lines of text on the standard output.
    fn lines(self, lines: impl IntoIterator<Item = String>) -> Result<(), Failure> {
        lines.into_iter().try_for_each(|line| print_line(line).map_err(unwritten))
    }

    /// JSON on the standard output, on one line, unchanged.
    fn json(self, data: &Node) -> Result<(), Failure> {
        print_json(data.to_json()).map_err(unwritten)
    }

    /// A JSON document: on one line, or indented in text output.
    pub fn document(self, document: &Node) -> Result<(), Failure> {
        if self.json {
            self.json(document)
        } else {
            print_lines(document.to_json_pretty()).map_err(unwritten)
        }
    }

    /// A note for a person on the standard error, in text output only.
    fn note(self, note: impl std::fmt::Display) {
        if !self.json {
            print_error(note);
        }
    }

    /// `data` as JSON, or the text that `text` makes of it.
    fn data(self, data: &Node, text: impl FnOnce(&Node) -> Vec<String>) -> Result<(), Failure> {
        if self.json { self.json(data) } else { self.lines(text(data)) }
    }

    /// A record: JSON, or `key: value` lines.
    fn record(self, envelope: &Envelope) -> Result<(), Failure> {
        self.data(&envelope.data, text::record)
    }

    /// A list: JSON, or a table with `columns`; a note when it is empty.
    fn list(self, list: &Envelope, columns: &[Column], empty: &str) -> Result<(), Failure> {
        if self.json {
            return self.json(&list.data);
        }
        if list.items().is_empty() {
            self.note(empty);
            return Ok(());
        }
        self.lines(text::table(columns, list.items()))
    }

    /// One page of a list, with a note on how to get the next one.
    fn page(self, page: &Envelope, columns: &[Column], empty: &str) -> Result<(), Failure> {
        self.list(page, columns, empty)?;
        if let Some(cursor) = page.data.field("next_cursor").as_str() {
            let total = page.data.field("total");
            let shown = page.items().len();
            self.note(format!("{shown} of {} shown; the next page: --cursor {cursor}", text::cell(total)));
        }
        Ok(())
    }

    /// One record of a stream, as JSON or as the line that `text` makes of it; [`Flow::OutputClosed`] when
    /// nobody reads any more.
    fn stream_record(self, record: &Node, text: impl FnOnce(&Node) -> String) -> Flow {
        let printed = if self.json { print_json(record.to_json()) } else { print_line(text(record)) };
        match printed {
            Ok(()) => Flow::Counted,
            Err(_) => Flow::OutputClosed,
        }
    }

    /// The report of records the server dropped because this reader was too slow: a record of the
    /// stream in JSON, a note in text. It does not count towards `--count`.
    fn dropped(self, record: &Node) -> Flow {
        if self.json {
            if print_json(record.to_json()).is_err() {
                return Flow::OutputClosed;
            }
        } else {
            let count = text::cell(record.field("count"));
            print_error(format!(
                "microrti-cli: the server dropped {count} records: this reader was too slow"
            ));
        }
        Flow::Skipped
    }
}

/// An output that could not be written.
fn unwritten(error: anyhow::Error) -> Failure {
    Failure::io(format!("{error:#}"))
}

/// Lists whose items are the rows of `data.items`, or of `data` itself when it is an array.
fn rows(envelope: &Envelope) -> Result<&[Node], Failure> {
    envelope
        .data
        .get("items")
        .unwrap_or(&envelope.data)
        .as_array()
        .ok_or_else(|| Failure::invalid_response("the answer is not a list (`data.items`)"))
}

/// Rows printed as JSON (the data unchanged) or as a table.
fn print_rows(out: Output, envelope: &Envelope, columns: &[Column], empty: &str) -> Result<(), Failure> {
    let items = rows(envelope)?;
    if out.json {
        return out.json(&envelope.data);
    }
    if items.is_empty() {
        out.note(empty);
        return Ok(());
    }
    out.lines(text::table(columns, items))
}

const FEDERATIONS: &[Column] = &[
    column("NAME", &["name"]),
    column("TIME", &["time_representation"]),
    column("FEDERATES", &["federates"]),
    column("CREATED_AT", &["created_at"]),
];

const FEDERATES: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("TYPE", &["type"]),
    column("HOST", &["host"]),
    column("SESSION", &["session"]),
    column("REGULATING", &["regulating"]),
    column("CONSTRAINED", &["constrained"]),
    column("JOINED_AT", &["joined_at"]),
];

const SESSIONS: &[Column] = &[
    column("ID", &["id"]),
    column("TRANSPORT", &["transport"]),
    column("PEER", &["peer"]),
    column("STATE", &["state"]),
    column("CONNECTED", &["connected"]),
    column("FEDERATION", &["federate", "federation"]),
    column("FEDERATE", &["federate"]),
    column("LAST_ACTIVITY_AT", &["last_activity_at"]),
];

const TRACE_RULES: &[Column] = &[
    column("RULE", &["id"]),
    column("FEDERATION", &["federation"]),
    column("FEDERATE", &["federate_name"]),
    column("TYPE", &["federate_type"]),
    column("SERVICES", &["config", "services"]),
    column("CALLBACKS", &["config", "callbacks"]),
    column("TO", &["config", "destination"]),
    column("CREATED_AT", &["created_at"]),
];

const EVENTS: &[Column] = &[
    column("SEQ", &["seq"]),
    column("TIME", &["time"]),
    column("LEVEL", &["level"]),
    column("KIND", &["kind"]),
    column("HOST", &["host"]),
    column("FEDERATION", &["federation"]),
    column("FEDERATE", &["federate"]),
    column("MESSAGE", &["message"]),
];

const MODULES: &[Column] = &[
    column("INDEX", &["index"]),
    column("DESIGNATOR", &["designator"]),
    column("SERVICE", &["brought_by", "service"]),
    column("FEDERATE", &["brought_by", "federate"]),
    column("MIM", &["is_mim"]),
    column("BYTES", &["bytes"]),
];

const TIME: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("REG", &["regulating"]),
    column("CON", &["constrained"]),
    column("TIME", &["logical_time"]),
    column("LOOKAHEAD", &["lookahead"]),
    column("GALT", &["galt"]),
    column("LITS", &["lits"]),
    column("STATE", &["state"]),
    column("REQUEST", &["request", "kind"]),
    column("REQUESTED", &["request", "time"]),
    column("GRANTS", &["grants"]),
];

const SYNC_POINTS: &[Column] = &[
    column("LABEL", &["label"]),
    column("STATE", &["state"]),
    column("SCOPE", &["scope"]),
    column("REGISTERED_BY", &["registered_by"]),
    column("ACHIEVED", &["achieved"]),
    column("PENDING", &["pending"]),
];

const OBJECTS: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("CLASS", &["class"]),
    column("REGISTERED_BY", &["registered_by"]),
];

const ATTRIBUTES: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("OWNER", &["owner"]),
    column("OWNERSHIP", &["ownership"]),
    column("VALUE", &["last_value", "value"]),
    column("TIMESTAMP", &["last_value", "timestamp"]),
    column("PRODUCER", &["last_value", "producer"]),
    column("UPDATED_AT", &["last_value", "updated_at"]),
];

const KNOWN_BY: &[Column] = &[column("FEDERATE", &["federate"]), column("KNOWN_CLASS", &["known_class"])];

const LOST: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("TYPE", &["type"]),
    column("HOST", &["host"]),
    column("LOST_AT", &["lost_at"]),
    column("CAUSE", &["cause"]),
];

const KNOWN_OBJECTS: &[Column] = &[
    column("HANDLE", &["handle"]),
    column("NAME", &["name"]),
    column("REGISTERED_CLASS", &["registered_class"]),
    column("KNOWN_CLASS", &["known_class"]),
    column("OWNED_ATTRIBUTES", &["owned_attributes"]),
];

const EXCEPTIONS: &[Column] = &[
    column("TIME", &["time"]),
    column("SERVICE", &["service"]),
    column("EXCEPTION", &["exception"]),
    column("MESSAGE", &["message"]),
    column("HINT", &["hint"]),
    column("COMMAND", &["command"]),
];

fn federation_path(federation: &str) -> String {
    format!("/v1/federations/{}", encode(federation))
}

fn federates_path(federation: &str) -> String {
    format!("{}/federates", federation_path(federation))
}

/// The handle of a federate given as a handle, or by name with `by_name`.
fn federate_handle(
    client: &AdminClient,
    federation: &str,
    federate: &str,
    by_name: bool,
) -> Result<u64, Failure> {
    if !by_name {
        return federate.parse().map_err(|_| {
            Failure::usage(format!("`{federate}` is not a federate handle"))
                .with_hint("give the handle (a number), or the name with --by-name")
        });
    }
    let list = client.get_all(&federates_path(federation), &Query::new())?;
    let found = list.items().iter().find(|item| item.field("name").as_str() == Some(federate));
    match found.and_then(|item| item.field("handle").as_u64()) {
        Some(handle) => Ok(handle),
        None => Err(Failure::new(
            Exit::NotFound,
            "federate_not_found",
            format!("federation {federation} has no federate named {federate}"),
        )
        .with_hint(format!("microrti-cli federates list {federation}"))),
    }
}

/// The federate an action is for, by its name when it was given by name: should another one have its handle
/// by the time the action is done, the server does nothing.
fn meant(at: &FederateRef) -> Option<(String, Node)> {
    at.by_name.then(|| ("federate_name".to_owned(), Node::from(at.federate.as_str())))
}

/// The path of a federate.
fn federate_path(client: &AdminClient, at: &FederateRef) -> Result<String, Failure> {
    let handle = federate_handle(client, &at.federation, &at.federate, at.by_name)?;
    Ok(format!("{}/{handle}", federates_path(&at.federation)))
}

fn server(client: &AdminClient, out: Output, command: &ServerCommand) -> Result<(), Failure> {
    match command {
        ServerCommand::Info => out.record(&client.get("/v1/server", &Query::new())?),
        ServerCommand::Settings => out.record(&client.get("/v1/server/settings", &Query::new())?),
        ServerCommand::Env => out.record(&client.get("/v1/server/environment", &Query::new())?),
        ServerCommand::Auth => out.record(&client.get("/v1/server/authorization", &Query::new())?),
        ServerCommand::Log { filter } => {
            let body = Node::Object(vec![("filter".into(), Node::from(filter.as_str()))]);
            out.record(&client.json("PUT", "/v1/server/log", &Query::new(), Some(&body))?)
        }
        ServerCommand::Dump => {
            let dump = client.get("/v1/server/dump", &Query::new())?;
            out.document(&dump.data)
        }
        ServerCommand::Shutdown { yes, grace } => {
            confirm(*yes, "shut the server down")?;
            let mut body = Vec::new();
            if let Some(grace) = grace {
                body.push(("grace_seconds".to_owned(), Node::from(*grace)));
            }
            let body = Node::Object(body).to_json();
            let reply = client.call("POST", "/v1/server/shutdown", accept::JSON, Some(body.as_bytes()))?;
            if !reply.is_success() {
                return Err(client.error_reply("POST", "/v1/server/shutdown", &reply));
            }
            // 202 with the envelope, or with the bare object: both are read.
            let answer = Node::parse_slice(&reply.body).map_err(|error| {
                Failure::invalid_response(format!(
                    "POST /v1/server/shutdown: the answer is not JSON ({error})"
                ))
            })?;
            let data = answer.get("data").cloned().unwrap_or(answer);
            out.data(&data, |_| vec!["the server is shutting down".to_owned()])
        }
    }
}

fn health(global: &Global, out: Output) -> Result<(), Failure> {
    let client = client(global)?;
    // Whatever goes wrong, the answer of `health` is "no": exit status 5.
    let unhealthy = |failure: Failure| Failure { exit: Exit::Unreachable, ..failure };
    let body = client.health().map_err(unhealthy)?;
    let status = body.field("status").as_str().unwrap_or_default().to_owned();
    if status != "ok" {
        return Err(unhealthy(Failure::invalid_response(format!(
            "GET {}/healthz answered {}, not {{\"status\":\"ok\"}}",
            client.base(),
            body.to_json()
        ))));
    }
    out.data(&body, |_| vec![status])
}

/// The filters of `events` as query parameters, and the handle of `--federate`.
fn event_query(client: &AdminClient, arguments: &EventsArgs) -> Result<(Query, Option<u64>), Failure> {
    let mut query = Query::new();
    query.push_opt("since", arguments.since);
    query.push_opt("level", arguments.level.map(name_of));
    if !arguments.kind.is_empty() {
        query.push("kind", arguments.kind.join(","));
    }
    query.push_opt("federation", arguments.federation.as_deref());
    let handle = match (&arguments.federate, &arguments.federation, arguments.by_name) {
        (None, _, _) => None,
        (Some(_), None, true) => return Err(Failure::usage("--federate with --by-name needs --federation")),
        (Some(federate), federation, by_name) => {
            let federation = federation.as_deref().unwrap_or_default();
            Some(federate_handle(client, federation, federate, by_name)?)
        }
    };
    query.push_opt("federate", handle);
    query.push_opt("session", arguments.session.as_deref());
    query.push_opt("host", arguments.host.as_deref());
    Ok((query, handle))
}

/// Whether a streamed event passes the filters of `events`. The server filters too; this keeps the
/// output right if it does not.
fn event_wanted(arguments: &EventsArgs, federate: Option<u64>, event: &Node) -> bool {
    let level = |name: &str| Level::from_str(name, true).ok();
    let below =
        |minimum: Level| event.field("level").as_str().and_then(level).is_some_and(|level| level < minimum);
    let kind = event.field("kind").as_str().unwrap_or_default();
    let differs = |wanted: Option<&str>, key: &str| {
        wanted.is_some_and(|wanted| event.field(key).as_str() != Some(wanted))
    };
    !(arguments.level.is_some_and(below)
        || (!arguments.kind.is_empty() && !arguments.kind.iter().any(|wanted| wanted == kind))
        || differs(arguments.federation.as_deref(), "federation")
        || differs(arguments.host.as_deref(), "host")
        || federate.is_some_and(|handle| event.at(&["federate", "handle"]).as_u64() != Some(handle))
        || differs(arguments.session.as_deref(), "session"))
}

/// An event on one line: sequence number, time, level, kind, message, then the host it comes from, the hint
/// and the command that helps, when there are some.
fn event_line(event: &Node) -> String {
    let mut line = format!(
        "{} {} {:<5} {} {}",
        text::cell(event.field("seq")),
        text::cell(event.field("time")),
        text::cell(event.field("level")),
        text::cell(event.field("kind")),
        text::cell(event.field("message")),
    );
    for key in ["host", "hint", "command"] {
        if let Some(value) = event.field(key).as_str() {
            line.push_str(&format!(" ({key}: {value})"));
        }
    }
    line
}

fn events(client: &AdminClient, out: Output, arguments: &EventsArgs) -> Result<(), Failure> {
    if let Some(EventsCommand::Show { seq }) = &arguments.command {
        return out.record(&client.get(&format!("/v1/events/{seq}"), &Query::new())?);
    }
    let (mut query, federate) = event_query(client, arguments)?;
    if !arguments.follow.follow {
        query.push_opt("limit", arguments.limit).push_opt("cursor", arguments.cursor.as_deref());
        let page = client.get_page("/v1/events", &query)?;
        return out.page(&page, EVENTS, "no events");
    }
    let bounds = follow_bounds(&arguments.follow)?;
    push_bounds(&mut query, bounds);
    let stop = stop_flag()?;
    let stream = client.stream("/v1/events/stream", &query)?;
    stream::follow(&stream, bounds, &stop, |event| {
        if event.field("kind").as_str() == Some("dropped") {
            return Ok(out.dropped(event));
        }
        if !event_wanted(arguments, federate, event) {
            return Ok(Flow::Skipped);
        }
        Ok(out.stream_record(event, event_line))
    })?;
    Ok(())
}

fn follow_bounds(follow: &Follow) -> Result<Bounds, Failure> {
    bounds(follow.seconds, follow.count)
}

fn sessions(client: &AdminClient, out: Output, command: &SessionsCommand) -> Result<(), Failure> {
    match command {
        SessionsCommand::List { host, federation } => {
            let mut query = Query::new();
            query.push_opt("host", host.as_deref()).push_opt("federation", federation.as_deref());
            out.list(&client.get_all("/v1/sessions", &query)?, SESSIONS, "no sessions")
        }
        SessionsCommand::Show { id } => {
            out.record(&client.get(&format!("/v1/sessions/{id}"), &Query::new())?)
        }
        SessionsCommand::Close { id, yes } => {
            confirm(*yes, &format!("close session {id}"))?;
            let closed = client.json("DELETE", &format!("/v1/sessions/{id}"), &Query::new(), None)?;
            out.data(&closed.data, |_| vec![format!("session {id} closed")])
        }
    }
}

fn federation(client: &AdminClient, out: Output, command: &FederationCommand) -> Result<(), Failure> {
    match command {
        FederationCommand::Show { federation } => {
            out.record(&client.get(&federation_path(federation), &Query::new())?)
        }
        FederationCommand::Destroy { federation, yes, force, resign_action } => {
            confirm(*yes, &format!("destroy federation {federation}"))?;
            let mut query = Query::new();
            if *force {
                query.push("force", "true");
            }
            query.push_opt("resign_action", resign_action.map(name_of));
            let destroyed =
                client.json("DELETE", &federation_path(federation), &query, None).map_err(|failure| {
                    if failure.exit == Exit::Conflict && failure.hint.is_none() {
                        failure.with_hint(
                        "resign the federates first (microrti-cli federate resign), or destroy with --force \
                         --resign-action ACTION",
                    )
                    } else {
                        failure
                    }
                })?;
            out.data(&destroyed.data, |data| {
                let mut lines = vec![format!("federation {federation} destroyed")];
                let resigned = data.field("resigned");
                if resigned.as_array().is_some_and(|resigned| !resigned.is_empty()) {
                    lines.push(format!("resigned federates: {}", text::cell(resigned)));
                }
                lines
            })
        }
        FederationCommand::Fom { federation, xml, out: file } => {
            let path = format!("{}/fom", federation_path(federation));
            if *xml {
                let mut query = Query::new();
                query.push("format", "xml");
                let document = client.document(&path, &query, accept::XML)?;
                return document_output(out, &document, file.as_deref(), "fom");
            }
            let fom = client.get(&path, &Query::new())?;
            match file {
                Some(file) => {
                    let pretty = fom.data.to_json_pretty() + "\n";
                    document_output(out, pretty.as_bytes(), Some(file), "fom")
                }
                None => out.data(&fom.data, fom_tree),
            }
        }
        FederationCommand::Modules { federation } => {
            let modules =
                client.get_all(&format!("{}/fom/modules", federation_path(federation)), &Query::new())?;
            out.list(&modules, MODULES, &format!("{federation} has no FOM modules"))
        }
        FederationCommand::Module { federation, index, out: file } => {
            let path = format!("{}/fom/modules/{index}", federation_path(federation));
            let document = client.document(&path, &Query::new(), accept::XML)?;
            document_output(out, &document, file.as_deref(), "module")
        }
        FederationCommand::Time { federation, follow, interval } => {
            let path = format!("{}/time", federation_path(federation));
            let empty = format!("no federates joined to {federation}");
            if !follow.follow {
                return print_rows(out, &client.get(&path, &Query::new())?, TIME, &empty);
            }
            poll(client, out, &path, follow, *interval, |envelope| {
                let mut lines = vec![format!(
                    "{} (revision {})",
                    text::cell(&envelope.as_of),
                    text::cell(&envelope.revision)
                )];
                lines.extend(text::table(TIME, rows(envelope)?));
                Ok(lines)
            })
        }
        FederationCommand::SyncPoints { federation } => {
            let path = format!("{}/sync-points", federation_path(federation));
            print_rows(out, &client.get(&path, &Query::new())?, SYNC_POINTS, "no synchronization points")
        }
        FederationCommand::Objects { federation, class, registered_by, by_name, limit, cursor } => {
            let mut query = Query::new();
            query.push_opt("class", class.as_deref());
            match registered_by.as_deref() {
                // The MOM instances: the API takes `rti` as it shows it.
                Some("rti") => {
                    query.push("registered_by", "rti");
                }
                Some(federate) => {
                    query.push("registered_by", federate_handle(client, federation, federate, *by_name)?);
                }
                None => {}
            }
            query.push_opt("limit", *limit).push_opt("cursor", cursor.as_deref());
            let page = client.get_page(&format!("{}/objects", federation_path(federation)), &query)?;
            out.page(&page, OBJECTS, "no object instances")
        }
        FederationCommand::Object { federation, object } => {
            let path = format!("{}/objects/{object}", federation_path(federation));
            out.data(&client.get(&path, &Query::new())?.data, object_text)
        }
        FederationCommand::Lost { federation } => {
            let path = format!("{}/lost-federates", federation_path(federation));
            out.list(&client.get_all(&path, &Query::new())?, LOST, "no lost federates")
        }
        FederationCommand::DiagnoseJoin { federation } => {
            let path = format!("{}/diagnose-join", federation_path(federation));
            out.record(&client.json("POST", &path, &Query::new(), Some(&Node::Object(Vec::new())))?)
        }
        FederationCommand::Watch { federation, class, kind, seconds, count } => {
            let bounds = bounds(*seconds, *count)?;
            let mut query = Query::new();
            for class in class {
                query.push("class", class);
            }
            if !kind.is_empty() {
                query.push("kind", kind.iter().map(|kind| name_of(*kind)).collect::<Vec<_>>().join(","));
            }
            push_bounds(&mut query, bounds);
            let stop = stop_flag()?;
            let stream = client.stream(&format!("{}/traffic/stream", federation_path(federation)), &query)?;
            stream::follow(&stream, bounds, &stop, |record| {
                if record.field("kind").as_str() == Some("dropped") {
                    return Ok(out.dropped(record));
                }
                Ok(out.stream_record(record, traffic_line))
            })?;
            Ok(())
        }
    }
}

/// Polls `path` every `interval` within the bounds of `follow`: one JSON line per poll, or the text
/// that `text` makes of it.
fn poll(
    client: &AdminClient,
    out: Output,
    path: &str,
    follow: &Follow,
    interval: f64,
    text: impl Fn(&Envelope) -> Result<Vec<String>, Failure>,
) -> Result<(), Failure> {
    let bounds = follow_bounds(follow)?;
    let interval = seconds(interval, "--interval")?;
    let stop = stop_flag()?;
    let mut first = true;
    stream::poll(interval, bounds, &stop, || {
        let envelope = client.get(path, &Query::new())?;
        if out.json {
            return Ok(out.stream_record(&envelope.data, Node::to_json));
        }
        let mut lines = text(&envelope)?;
        if !std::mem::take(&mut first) {
            lines.insert(0, String::new());
        }
        for line in lines {
            if print_line(line).is_err() {
                return Ok(Flow::OutputClosed);
            }
        }
        Ok(Flow::Counted)
    })?;
    Ok(())
}

/// A document (XML, or JSON for a file) to the standard output or to `file`.
fn document_output(out: Output, document: &[u8], file: Option<&Path>, what: &str) -> Result<(), Failure> {
    if let Some(file) = file {
        std::fs::write(file, document)
            .map_err(|error| Failure::io(format!("cannot write {}: {error}", file.display())))?;
        let written = Node::Object(vec![
            ("file".into(), Node::from(file.display().to_string().as_str())),
            ("bytes".into(), Node::from(document.len() as u64)),
        ]);
        return out
            .data(&written, |_| vec![format!("{} bytes written to {}", document.len(), file.display())]);
    }
    if out.json {
        let content = String::from_utf8_lossy(document);
        return out.json(&Node::Object(vec![(what.into(), Node::from(content.as_ref()))]));
    }
    print_document(document).map_err(unwritten)
}

/// The merged FDD as a tree: object classes with their attributes, interaction classes with their
/// parameters, dimensions, then the rest.
fn fom_tree(fom: &Node) -> Vec<String> {
    let mut lines = vec!["object classes:".to_owned()];
    for class in roots(fom.field("object_classes")) {
        object_class_tree(class, 1, &mut lines);
    }
    lines.push("interaction classes:".to_owned());
    for class in roots(fom.field("interaction_classes")) {
        interaction_class_tree(class, 1, &mut lines);
    }
    let shown = ["object_classes", "interaction_classes"];
    let rest = fom.as_object().unwrap_or_default().iter().filter(|(key, _)| !shown.contains(&key.as_str()));
    lines.extend(text::record(&Node::Object(rest.cloned().collect())));
    lines
}

/// The roots of a class tree: one class, or an array of them.
fn roots(tree: &Node) -> Vec<&Node> {
    match tree {
        Node::Null => Vec::new(),
        Node::Array(classes) => classes.iter().collect(),
        class => vec![class],
    }
}

fn class_label(class: &Node) -> String {
    format!("{} ({})", text::cell(class.field("name")), text::cell(class.field("handle")))
}

fn object_class_tree(class: &Node, depth: usize, lines: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    lines.push(format!("{pad}{}", class_label(class)));
    for attribute in class.field("attributes").as_array().unwrap_or_default() {
        let details: Vec<String> = ["data_type", "transportation", "order", "update_type", "update_rate"]
            .iter()
            .map(|key| attribute.field(key))
            .filter(|value| !value.is_null())
            .map(text::cell)
            .collect();
        lines.push(format!("{pad}  - {}: {}", class_label(attribute), details.join(", ")));
    }
    for child in class.field("children").as_array().unwrap_or_default() {
        object_class_tree(child, depth + 1, lines);
    }
}

fn interaction_class_tree(class: &Node, depth: usize, lines: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    let details: Vec<String> = ["transportation", "order"]
        .iter()
        .map(|key| class.field(key))
        .filter(|value| !value.is_null())
        .map(text::cell)
        .collect();
    if details.is_empty() {
        lines.push(format!("{pad}{}", class_label(class)));
    } else {
        lines.push(format!("{pad}{}: {}", class_label(class), details.join(", ")));
    }
    for parameter in class.field("parameters").as_array().unwrap_or_default() {
        lines.push(format!(
            "{pad}  - {}: {}",
            class_label(parameter),
            text::cell(parameter.field("data_type"))
        ));
    }
    for child in class.field("children").as_array().unwrap_or_default() {
        interaction_class_tree(child, depth + 1, lines);
    }
}

/// An object instance: its record, then its attributes with their decoded values, then the federates
/// that know it.
fn object_text(object: &Node) -> Vec<String> {
    let tables = ["attributes", "known_by"];
    let head: Vec<(String, Node)> = object
        .as_object()
        .unwrap_or_default()
        .iter()
        .filter(|(key, _)| !tables.contains(&key.as_str()))
        .cloned()
        .collect();
    let mut lines = text::record(&Node::Object(head));
    for (key, columns) in [("attributes", ATTRIBUTES), ("known_by", KNOWN_BY)] {
        let items = object.field(key).as_array().unwrap_or_default();
        if items.is_empty() {
            lines.push(format!("{key}: -"));
        } else {
            lines.push(format!("{key}:"));
            lines.extend(text::table(columns, items).into_iter().map(|line| format!("  {line}")));
        }
    }
    lines
}

/// One record of the traffic stream on one line, values decoded.
fn traffic_line(record: &Node) -> String {
    let kind = record.field("kind").as_str().unwrap_or("?");
    let mut line = format!("{kind:<11}");
    let mut field = |name: &str, value: &Node| {
        if !value.is_null() {
            line.push_str(&format!(" {name}={}", text::cell(value)));
        }
    };
    let keys: &[&str] = match kind {
        "update" => &["object", "class", "federate", "timestamp"],
        "interaction" => &["class", "federate", "timestamp"],
        "directed_interaction" => &["class", "object", "federate", "timestamp"],
        "register" => &["object", "name", "class", "federate"],
        "delete" => &["object", "federate", "timestamp"],
        _ => &[],
    };
    if keys.is_empty() {
        for (key, value) in record.as_object().unwrap_or_default() {
            if !["seq", "kind", "time"].contains(&key.as_str()) && value.is_scalar() {
                field(key, value);
            }
        }
    } else {
        for key in keys {
            field(key, record.field(key));
        }
    }
    if let Some(tag) = record.field("tag").as_str().and_then(text::tag_text) {
        line.push_str(&format!(" tag={tag}"));
    }
    for values in ["values", "parameters"] {
        for (name, value) in record.field(values).as_object().unwrap_or_default() {
            line.push_str(&format!(" {name}={}", text::cell(value)));
        }
    }
    line
}

/// One record of a trace on one line.
fn trace_line(record: &Node) -> String {
    let mut line = format!(
        "{} {:<8} {}",
        text::cell(record.field("time")),
        text::cell(record.field("direction")),
        text::cell(record.field("service")),
    );
    let arguments = record.field("arguments");
    if arguments.as_object().is_some_and(|entries| !entries.is_empty()) {
        line.push_str(&format!(" {}", text::cell(arguments)));
    }
    let result = record.field("result");
    if !result.is_null() {
        line.push_str(&format!(" -> {}", text::cell(result)));
    }
    let exception = record.field("exception");
    if !exception.is_null() {
        line.push_str(&format!(
            " !! {}: {}",
            text::cell(exception.field("kind")),
            text::cell(exception.field("message"))
        ));
    }
    if let Some(duration) = record.field("duration_us").as_u64() {
        line.push_str(&format!(" ({duration} us)"));
    }
    line
}

fn federate(client: &AdminClient, out: Output, command: &FederateCommand) -> Result<(), Failure> {
    match command {
        FederateCommand::Show(at) => out.record(&client.get(&federate_path(client, at)?, &Query::new())?),
        FederateCommand::Declarations { at, scope } => {
            let mut query = Query::new();
            query.push("scope", name_of(*scope));
            out.record(&client.get(&format!("{}/declarations", federate_path(client, at)?), &query)?)
        }
        FederateCommand::Ddm(at) => {
            out.record(&client.get(&format!("{}/ddm", federate_path(client, at)?), &Query::new())?)
        }
        FederateCommand::Objects(at) => {
            let path = format!("{}/known-objects", federate_path(client, at)?);
            out.list(
                &client.get_all(&path, &Query::new())?,
                KNOWN_OBJECTS,
                "the federate knows no object instances",
            )
        }
        FederateCommand::Perf { at, follow, interval } => {
            let path = format!("{}/performance", federate_path(client, at)?);
            if !follow.follow {
                return out.record(&client.get(&path, &Query::new())?);
            }
            poll(client, out, &path, follow, *interval, |envelope| {
                let mut lines = vec![format!(
                    "{} (revision {})",
                    text::cell(&envelope.as_of),
                    text::cell(&envelope.revision)
                )];
                lines.extend(text::record(&envelope.data));
                Ok(lines)
            })
        }
        FederateCommand::Exceptions(at) => {
            let path = format!("{}/exceptions", federate_path(client, at)?);
            print_rows(out, &client.get(&path, &Query::new())?, EXCEPTIONS, "no exceptions")
        }
        FederateCommand::Trace { at, services, no_callbacks, to, off, seconds, count } => {
            let path = format!("{}/trace", federate_path(client, at)?);
            if *off {
                let body = trace_configuration(false, &[], true, Destination::Stream);
                return out.record(&client.json("PUT", &path, &Query::new(), Some(&body))?);
            }
            let bounds = bounds(*seconds, *count)?;
            let previous = client.get(&path, &Query::new())?.data;
            let mut configuration = trace_configuration(true, services, !no_callbacks, *to);
            if let Node::Object(fields) = &mut configuration {
                fields.extend(meant(at));
            }
            let applied = client.json("PUT", &path, &Query::new(), Some(&configuration))?;
            if *to == Destination::File {
                return out.record(&applied);
            }
            out.note(format!("tracing federate {} of {} ({})", at.federate, at.federation, name_of(*to)));
            let mut query = Query::new();
            push_bounds(&mut query, bounds);
            let stop = stop_flag()?;
            let followed = client.stream(&format!("{path}/stream"), &query).and_then(|stream| {
                stream::follow(&stream, bounds, &stop, |record| {
                    if record.field("kind").as_str() == Some("dropped") {
                        return Ok(out.dropped(record));
                    }
                    Ok(out.stream_record(record, trace_line))
                })
            });
            // A trace to this command alone ends with it: the configuration of before is put back.
            if *to == Destination::Stream {
                let restored = client.json("PUT", &path, &Query::new(), Some(&previous));
                followed?;
                restored.map_err(|failure| {
                    let hint = format!(
                        "the trace of the federate may still be on: microrti-cli federate trace {} {} --off",
                        at.federation, at.federate
                    );
                    failure.with_hint(hint)
                })?;
            } else {
                followed?;
            }
            Ok(())
        }
        FederateCommand::Resign { at, resign_action, yes } => {
            confirm(*yes, &format!("resign federate {} of {}", at.federate, at.federation))?;
            let path = format!("{}/resign", federate_path(client, at)?);
            let mut body = vec![("resign_action".into(), Node::from(name_of(*resign_action).as_str()))];
            body.extend(meant(at));
            let body = Node::Object(body);
            let resigned = client.json("POST", &path, &Query::new(), Some(&body))?;
            out.data(&resigned.data, |_| {
                vec![format!("federate {} resigned from {}", at.federate, at.federation)]
            })
        }
    }
}

/// The trace configuration of `PUT …/trace`.
fn trace_configuration(
    enabled: bool,
    services: &[String],
    callbacks: bool,
    destination: Destination,
) -> Node {
    Node::Object(vec![
        ("enabled".into(), Node::Bool(enabled)),
        (
            "services".into(),
            Node::Array(services.iter().map(|service| Node::from(service.as_str())).collect()),
        ),
        ("callbacks".into(), Node::Bool(callbacks)),
        ("destination".into(), Node::from(name_of(destination).as_str())),
    ])
}

fn trace_rules(client: &AdminClient, out: Output, command: &TraceRulesCommand) -> Result<(), Failure> {
    match command {
        TraceRulesCommand::List => {
            let list = client.get_all("/v1/trace-rules", &Query::new())?;
            out.list(&list, TRACE_RULES, "no trace rules")
        }
        TraceRulesCommand::Add { federation, federate_name, federate_type, services, no_callbacks, to } => {
            let mut rule: Vec<(String, Node)> = [
                ("federation", federation),
                ("federate_name", federate_name),
                ("federate_type", federate_type),
            ]
            .into_iter()
            .filter_map(|(key, value)| Some((key.into(), Node::from(value.as_deref()?))))
            .collect();
            rule.push(("config".into(), trace_configuration(true, services, !no_callbacks, *to)));
            let body = Node::Object(rule);
            out.record(&client.json("POST", "/v1/trace-rules", &Query::new(), Some(&body))?)
        }
        TraceRulesCommand::Remove { rule } => {
            let removed = client.json("DELETE", &format!("/v1/trace-rules/{rule}"), &Query::new(), None)?;
            out.data(&removed.data, |_| vec![format!("trace rule {rule} removed")])
        }
    }
}

fn page(client: &AdminClient, out: Output, arguments: &PageArgs) -> Result<(), Failure> {
    let path = "/v1/page/ticket";
    let given = client.json("POST", path, &Query::new(), None)?.data;
    let Some(ticket) = given.field("ticket").as_str().filter(|ticket| !ticket.is_empty()) else {
        return Err(Failure::invalid_response(format!(
            "POST {}{path}: no ticket in the answer",
            client.base()
        )));
    };
    let url = client.page_url(ticket);
    if !arguments.print {
        match crate::browser::open(&url) {
            Ok(browser) => {
                let opened = Node::Object(vec![("opened".into(), Node::Bool(true))]);
                let told = out.data(&opened, |_| vec!["the administration page opens in the browser".into()]);
                browser.wait();
                return told;
            }
            Err(reason) => {
                out.note(format!("no browser opened ({reason}): open this address within a minute"))
            }
        }
    }
    let printed = Node::Object(vec![
        ("opened".into(), Node::Bool(false)),
        ("url".into(), Node::from(url.as_str())),
        ("expires_at".into(), given.field("expires_at").clone()),
    ]);
    out.data(&printed, |_| vec![url.clone()])
}

/// Milliseconds, rounded to microseconds.
fn milliseconds(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 1e6).round() / 1e3
}

fn number(value: f64) -> Node {
    serde_json::Number::from_f64(value).map_or(Node::Null, Node::Number)
}

fn ping(client: &AdminClient, out: Output, count: u32) -> Result<(), Failure> {
    for _ in 0..count {
        let start = Instant::now();
        client.health()?;
        let health = start.elapsed();
        let asked = Instant::now();
        let server = client.get("/v1/server", &Query::new())?;
        let (health, info) = (milliseconds(health), milliseconds(asked.elapsed()));
        let (name, version) = (server.data.field("name").clone(), server.data.field("version").clone());
        let answer = Node::Object(vec![
            ("rti".into(), Node::from(client.base())),
            ("healthz_ms".into(), number(health)),
            ("server_ms".into(), number(info)),
            ("name".into(), name.clone()),
            ("version".into(), version.clone()),
        ]);
        out.data(&answer, |_| {
            vec![format!(
                "{}: healthz {health} ms, server {info} ms ({} {})",
                client.base(),
                text::cell(&name),
                text::cell(&version)
            )]
        })?;
    }
    Ok(())
}

fn ping_fedpro(global: &Global, out: Output, arguments: &PingArgs, address: &str) -> Result<(), Failure> {
    let timeout = timeout(global)?;
    let mut settings = arguments.settings.clone();
    if !settings.iter().any(|setting| setting.trim().to_ascii_uppercase().starts_with("FED_TIMEOUT_CONNECT"))
    {
        settings.push(format!("FED_TIMEOUT_CONNECT={}", timeout.as_secs_f64()));
    }
    let options = ConnectOptions {
        rti: address.to_owned(),
        password: arguments.password.clone(),
        tls_trust_anchors: global.tls_trust_anchors.clone(),
        settings,
    };
    let configuration = options.configuration();
    FedProOptions::new()
        .apply_settings(configuration.additional_settings())
        .map_err(|error| Failure::usage(format!("unusable --setting: {error}")))?;
    for _ in 0..arguments.count {
        let start = Instant::now();
        let rti = RtiAmbassador::new();
        let connected = match &options.password {
            Some(password) => rti.connect_with_configuration_and_credentials(
                NullFederateAmbassador,
                CallbackModel::Evoked,
                &configuration,
                &Credentials::plain_text_password(password),
            ),
            None => {
                rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
            }
        };
        if let Err(error) = connected {
            let message = format!("cannot connect to the RTI at {address}: {error}");
            return Err(match error.kind {
                ExceptionKind::ConnectionFailed => Failure::unreachable(message).with_hint(
                    "is a Federate Protocol listener at that address? tcp://HOST[:PORT], tls://, ws:// or wss://",
                ),
                ExceptionKind::Unauthorized if options.password.is_some() => {
                    let hint = password_hint(&error.message);
                    Failure::new(Exit::Refused, codes::UNAUTHORIZED, message)
                        .with_hint(hint.trim_start_matches("hint: ").to_owned())
                }
                ExceptionKind::Unauthorized => Failure::new(Exit::Refused, codes::UNAUTHORIZED, message)
                    .with_hint("this RTI requires authorization: give --password or MICRORTI_PASSWORD"),
                _ => Failure::new(Exit::Failure, codes::FEDPRO, message),
            });
        }
        let connect = start.elapsed();
        let leaving = Instant::now();
        rti.disconnect().map_err(|error| {
            Failure::new(Exit::Failure, codes::FEDPRO, format!("Disconnect from {address}: {error}"))
        })?;
        let (connect, disconnect, total) =
            (milliseconds(connect), milliseconds(leaving.elapsed()), milliseconds(start.elapsed()));
        let answer = Node::Object(vec![
            ("fedpro".into(), Node::from(address)),
            ("connect_ms".into(), number(connect)),
            ("disconnect_ms".into(), number(disconnect)),
            ("total_ms".into(), number(total)),
        ]);
        out.data(&answer, |_| {
            vec![format!(
                "{address}: connected in {connect} ms, disconnected in {disconnect} ms, {total} ms in all"
            )]
        })?;
    }
    Ok(())
}

/// The body of `api --data`: JSON text, `@FILE`, or `@-` for the standard input; checked to be JSON.
fn api_body(data: &str) -> Result<Vec<u8>, Failure> {
    let body = match data.strip_prefix('@') {
        Some("-") => {
            let mut body = Vec::new();
            std::io::Read::read_to_end(&mut std::io::stdin(), &mut body)
                .map_err(|error| Failure::io(format!("cannot read the standard input: {error}")))?;
            body
        }
        Some(file) => {
            std::fs::read(file).map_err(|error| Failure::usage(format!("cannot read {file}: {error}")))?
        }
        None => data.as_bytes().to_vec(),
    };
    Node::parse_slice(&body).map_err(|error| Failure::usage(format!("--data is not JSON: {error}")))?;
    Ok(body)
}

fn api(client: &AdminClient, out: Output, arguments: &ApiArgs) -> Result<(), Failure> {
    let method = arguments.method.to_ascii_uppercase();
    if !arguments.path.starts_with('/') {
        return Err(Failure::usage(format!("the path {} does not start with /", arguments.path))
            .with_hint("for example /v1/server, or /v1/events?level=warn"));
    }
    let body = arguments.data.as_deref().map(api_body).transpose()?;
    let route = arguments.path.split('?').next().unwrap_or_default();
    if method == "GET" && route.ends_with("/stream") {
        let (path, query) = match arguments.path.split_once('?') {
            Some((path, query)) => (path, format!("?{query}")),
            None => (arguments.path.as_str(), String::new()),
        };
        let bounds = bounds(arguments.seconds, arguments.count)?;
        let stop = stop_flag()?;
        // The query string is the caller's, as written.
        let stream = client.stream(&format!("{path}{query}"), &Query::new())?;
        stream::follow(&stream, bounds, &stop, |record| Ok(out.stream_record(record, Node::to_json)))?;
        return Ok(());
    }
    let reply = client.call(&method, &arguments.path, "application/json, */*;q=0.5", body.as_deref())?;
    if !reply.is_success() {
        return Err(client.error_reply(&method, &arguments.path, &reply));
    }
    match Node::parse_slice(&reply.body) {
        Ok(answer) if reply.is_json() || reply.content_type.is_none() => out.document(&answer),
        _ => print_document(&reply.body).map_err(unwritten),
    }
}
