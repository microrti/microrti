//! `describe`: the command tree of the tool, taken from its parser, the schema of the API (its `.proto`
//! files, which `--json` output follows as ProtoJSON) and the OpenAPI document of the API, as one JSON
//! document for programs and agents.

use clap::{ArgAction, CommandFactory};
use microrti_admin_proto::token_file;
use microrti_cli::admin::client::accept;
use microrti_cli::admin::{AdminClient, Exit, Failure, Node};

use crate::Cli;
use crate::commands::{Output, TOKEN_VARIABLE};

/// The environment variables the tool reads, with what they hold.
const ENVIRONMENT: &[(&str, &str)] = &[
    ("MICRORTI_RTI", "the URL of the administration API, when --rti is not given"),
    (TOKEN_VARIABLE, "the bearer token itself, when --token-file is not given"),
    (
        token_file::DIRECTORY_VARIABLE,
        "the directory where the servers of this host leave their tokens, in place of ~/.microrti/tokens \
         (%LOCALAPPDATA%\\microrti\\tokens on Windows)",
    ),
    ("MICRORTI_CLI_FORMAT", "json for JSON output, as --json; text (or empty) for text"),
    ("MICRORTI_PASSWORD", "the password of ping --fedpro, when --password is not given"),
    ("MICRORTI_NO_UPDATE_CHECK", "anything but empty or 0: never look for a newer release"),
];

/// Prints the description: indented JSON in text output, one line with `--json`.
pub fn describe(client: Option<&AdminClient>, out: Output) -> Result<(), Failure> {
    let mut command = Cli::command();
    command.build();
    let global: Vec<Node> =
        command.get_arguments().filter(|arg| listed(arg) && arg.is_global_set()).map(argument).collect();
    let commands: Vec<Node> = command.get_subcommands().map(|sub| subcommand(sub, "")).collect();
    let exit_codes: Vec<Node> = Exit::ALL
        .iter()
        .map(|exit| {
            Node::Object(vec![
                ("code".into(), Node::from(u64::from(exit.code()))),
                ("meaning".into(), Node::from(exit.meaning())),
            ])
        })
        .collect();
    let environment: Vec<Node> = ENVIRONMENT
        .iter()
        .map(|(name, meaning)| {
            Node::Object(vec![("name".into(), Node::from(*name)), ("meaning".into(), Node::from(*meaning))])
        })
        .collect();
    let (openapi, openapi_error) = match client {
        None => (Node::Null, Node::Null),
        Some(client) => match openapi(client) {
            Ok(document) => (document, Node::Null),
            Err(failure) => (Node::Null, failure.to_json().field("error").clone()),
        },
    };
    let description = Node::Object(vec![
        ("name".into(), Node::from(command.get_name())),
        ("version".into(), Node::from(env!("CARGO_PKG_VERSION"))),
        ("about".into(), styled(command.get_about())),
        ("global_options".into(), Node::Array(global)),
        ("commands".into(), Node::Array(commands)),
        ("exit_codes".into(), Node::Array(exit_codes)),
        ("environment".into(), Node::Array(environment)),
        ("schema".into(), schema()),
        ("openapi".into(), openapi),
        ("openapi_error".into(), openapi_error),
    ]);
    if out.json { out.line(description.to_json()) } else { out.line(description.to_json_pretty()) }
}

/// The schema of the API this tool was built with: the protobuf package and its `.proto` files. Every
/// JSON document of the API, and so every `--json` output, is ProtoJSON of one of its messages: field
/// names of the schema, integers of 64 bits as strings of decimal digits, a field with presence absent
/// when it has no value.
fn schema() -> Node {
    let files: Vec<Node> = microrti_admin_proto::SCHEMA
        .iter()
        .map(|(name, text)| {
            Node::Object(vec![("name".into(), Node::from(*name)), ("text".into(), Node::from(*text))])
        })
        .collect();
    Node::Object(vec![
        ("package".into(), Node::from(microrti_admin_proto::PACKAGE)),
        ("format".into(), Node::from("ProtoJSON: names of the schema, every field without presence written")),
        ("files".into(), Node::Array(files)),
    ])
}

/// The OpenAPI document of the server, bare or in the envelope of the API.
fn openapi(client: &AdminClient) -> Result<Node, Failure> {
    let reply = client.call("GET", "/v1/openapi.json", accept::JSON, None)?;
    if !reply.is_success() {
        return Err(client.error_reply("GET", "/v1/openapi.json", &reply));
    }
    let document = Node::parse_slice(&reply.body).map_err(|error| {
        Failure::invalid_response(format!(
            "GET {}/v1/openapi.json: the answer is not JSON ({error})",
            client.base()
        ))
    })?;
    if document.get("openapi").is_none()
        && let Some(data) = document.get("data")
    {
        return Ok(data.clone());
    }
    Ok(document)
}

/// Whether an argument is worth listing: not the help and version flags clap adds.
fn listed(arg: &clap::Arg) -> bool {
    !matches!(
        arg.get_action(),
        ArgAction::Help | ArgAction::HelpShort | ArgAction::HelpLong | ArgAction::Version
    )
}

fn styled(text: Option<&clap::builder::StyledStr>) -> Node {
    text.map_or(Node::Null, |text| Node::from(text.to_string().as_str()))
}

fn subcommand(command: &clap::Command, parent: &str) -> Node {
    let path = if parent.is_empty() {
        command.get_name().to_owned()
    } else {
        format!("{parent} {}", command.get_name())
    };
    let (positional, options): (Vec<&clap::Arg>, Vec<&clap::Arg>) = command
        .get_arguments()
        .filter(|arg| listed(arg) && !arg.is_global_set())
        .partition(|arg| arg.is_positional());
    let mut entries = vec![
        ("name".into(), Node::from(command.get_name())),
        ("path".into(), Node::from(path.as_str())),
        ("about".into(), styled(command.get_about())),
    ];
    if command.get_long_about().is_some() {
        entries.push(("long_about".into(), styled(command.get_long_about())));
    }
    entries.push(("arguments".into(), Node::Array(positional.into_iter().map(argument).collect())));
    entries.push(("options".into(), Node::Array(options.into_iter().map(argument).collect())));
    let commands: Vec<Node> = command
        .get_subcommands()
        .filter(|sub| sub.get_name() != "help")
        .map(|sub| subcommand(sub, &path))
        .collect();
    if !commands.is_empty() {
        entries.push(("commands".into(), Node::Array(commands)));
    }
    Node::Object(entries)
}

fn argument(arg: &clap::Arg) -> Node {
    let strings =
        |items: Vec<String>| Node::Array(items.iter().map(|item| Node::from(item.as_str())).collect());
    let takes_value =
        !matches!(arg.get_action(), ArgAction::SetTrue | ArgAction::SetFalse | ArgAction::Count);
    let mut entries = vec![("name".into(), Node::from(arg.get_id().as_str()))];
    if let Some(long) = arg.get_long() {
        entries.push(("long".into(), Node::from(format!("--{long}").as_str())));
    }
    entries.push(("help".into(), styled(arg.get_long_help().or(arg.get_help()))));
    entries.push(("required".into(), Node::Bool(arg.is_required_set())));
    entries.push(("takes_value".into(), Node::Bool(takes_value)));
    entries.push(("repeatable".into(), Node::Bool(matches!(arg.get_action(), ArgAction::Append))));
    let value_names = arg.get_value_names().unwrap_or_default().iter().map(ToString::to_string).collect();
    if takes_value {
        entries.push(("value_names".into(), strings(value_names)));
    }
    let defaults: Vec<String> =
        arg.get_default_values().iter().map(|value| value.to_string_lossy().into_owned()).collect();
    if takes_value && !defaults.is_empty() {
        entries.push(("default".into(), strings(defaults)));
    }
    let possible: Vec<String> = if takes_value {
        arg.get_possible_values()
            .iter()
            .filter(|value| !value.is_hide_set())
            .map(|value| value.get_name().to_owned())
            .collect()
    } else {
        Vec::new()
    };
    if !possible.is_empty() {
        entries.push(("possible_values".into(), strings(possible)));
    }
    if let Some(env) = arg.get_env() {
        entries.push(("env".into(), Node::from(env.to_string_lossy().as_ref())));
    }
    Node::Object(entries)
}
