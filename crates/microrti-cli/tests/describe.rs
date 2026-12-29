//! `describe`: the command tree from the parser, the exit statuses, the environment, and the OpenAPI
//! document of the server when it answers.

use crate::common;

use common::{ApiServer, ClosedPort, Options, envelope, json, run};
use serde_json::Value;

/// Every command of the contract (ADMIN-API.md § 4.2), by its path.
const COMMANDS: &[&str] = &[
    "server info",
    "server settings",
    "server env",
    "server auth",
    "server log",
    "server dump",
    "server shutdown",
    "health",
    "events",
    "events show",
    "sessions list",
    "sessions show",
    "sessions close",
    "federations list",
    "federation show",
    "federation destroy",
    "federation fom",
    "federation modules",
    "federation module",
    "federation time",
    "federation sync-points",
    "federation objects",
    "federation object",
    "federation lost",
    "federation diagnose-join",
    "federation watch",
    "federates list",
    "federate show",
    "federate declarations",
    "federate ddm",
    "federate objects",
    "federate perf",
    "federate exceptions",
    "federate trace",
    "federate resign",
    "trace-rules list",
    "trace-rules add",
    "trace-rules remove",
    "page",
    "ping",
    "api",
    "describe",
];

/// Every command of the tree, by path.
fn flatten<'a>(commands: &'a Value, into: &mut Vec<&'a Value>) {
    for command in commands.as_array().expect("an array of commands") {
        into.push(command);
        if let Some(children) = command.get("commands") {
            flatten(children, into);
        }
    }
}

fn find<'a>(all: &[&'a Value], path: &str) -> &'a Value {
    all.iter().find(|command| command["path"] == path).unwrap_or_else(|| panic!("no command {path}"))
}

fn names(list: &Value) -> Vec<&str> {
    list.as_array().unwrap().iter().map(|item| item["name"].as_str().unwrap()).collect()
}

#[test]
fn the_tree_has_every_command_of_the_contract_with_its_help() {
    let output = run(&["--json", "describe", "--offline"]).success();
    let description = output.json();
    assert_eq!(description["name"], "microrti-cli");
    assert_eq!(description["version"], env!("CARGO_PKG_VERSION"));
    let mut all = Vec::new();
    flatten(&description["commands"], &mut all);
    for path in COMMANDS {
        let command = find(&all, path);
        assert!(command["about"].as_str().is_some_and(|about| !about.is_empty()), "{path}");
        for argument in
            command["arguments"].as_array().unwrap().iter().chain(command["options"].as_array().unwrap())
        {
            assert!(argument["help"].as_str().is_some_and(|help| !help.is_empty()), "{path}: {argument}");
        }
    }
    // Gone for good.
    for gone in ["send", "monitor", "list", "members", "destroy"] {
        assert!(!all.iter().any(|command| command["path"] == gone), "{gone}");
    }
    // Arguments and options, with what a program needs to build a command line.
    let trace = find(&all, "federate trace");
    assert_eq!(names(&trace["arguments"]), ["federation", "federate"]);
    assert_eq!(
        names(&trace["options"]),
        ["by_name", "services", "no_callbacks", "to", "off", "seconds", "count"]
    );
    let to = &trace["options"].as_array().unwrap()[3];
    assert_eq!(to["long"], "--to");
    assert_eq!(to["possible_values"], serde_json::json!(["stream", "file", "both"]));
    assert_eq!(to["default"], serde_json::json!(["stream"]));
    let resign = find(&all, "federate resign");
    let action = resign["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["name"] == "resign_action")
        .unwrap();
    assert_eq!(action["required"], true);
    assert_eq!(action["possible_values"].as_array().unwrap().len(), 6);
    let kind = find(&all, "federation watch")["options"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["name"] == "kind")
        .unwrap()
        .clone();
    assert_eq!(kind["repeatable"], true);
    // The options every command takes, once.
    assert_eq!(
        names(&description["global_options"]),
        ["rti", "token_file", "json", "timeout", "tls_trust_anchors", "tls_insecure"]
    );
    assert_eq!(description["global_options"][0]["env"], "MICRORTI_RTI");
    assert!(
        !find(&all, "server info")["options"]
            .as_array()
            .unwrap()
            .iter()
            .any(|option| option["name"] == "rti")
    );
    // Exit statuses and environment.
    let codes: Vec<u64> = description["exit_codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|code| code["code"].as_u64().unwrap())
        .collect();
    assert_eq!(codes, [0, 1, 2, 3, 4, 5, 6]);
    let variables = names(&description["environment"]);
    for variable in [
        "MICRORTI_RTI",
        "MICRORTI_TOKEN",
        "MICRORTI_TOKEN_DIRECTORY",
        "MICRORTI_CLI_FORMAT",
        "MICRORTI_PASSWORD",
        "MICRORTI_NO_UPDATE_CHECK",
    ] {
        assert!(variables.contains(&variable), "{variable}");
    }
    assert_eq!((&description["openapi"], &description["openapi_error"]), (&Value::Null, &Value::Null));
    // Without --json, the same document, indented.
    let text = run(&["describe", "--offline"]).success();
    assert!(text.stdout.lines().count() > 100);
    assert_eq!(text.json(), description);
}

#[test]
fn the_openapi_document_of_the_server_is_included() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let document =
        r#"{"openapi":"3.1.0","info":{"title":"MicroRTI administration API","version":"1"},"paths":{}}"#;
    server.on("GET", "/v1/openapi.json", json(200, document));
    let output = run(&options.args(&["--json", "describe"])).success();
    let description = output.json();
    assert_eq!(description["openapi"], serde_json::from_str::<Value>(document).unwrap());
    assert_eq!(description["openapi_error"], Value::Null);
    let request = server.only();
    assert_eq!(request.target, "/v1/openapi.json");
    assert_eq!(request.header("authorization"), Some(format!("Bearer {}", common::TOKEN).as_str()));
    // In the envelope of the API, too.
    server.on("GET", "/v1/openapi.json", json(200, &envelope(document)));
    let description = run(&options.args(&["--json", "describe"])).success().json();
    assert_eq!(description["openapi"]["openapi"], "3.1.0");
    // --offline asks nothing.
    server.clear();
    run(&options.args(&["describe", "--offline"])).success();
    assert!(server.requests().is_empty());
}

#[test]
fn without_the_server_the_tree_is_still_described() {
    let closed = ClosedPort::new();
    let url = format!("http://127.0.0.1:{}", closed.number());
    let description = run(&["--rti", &url, "--json", "describe"]).success().json();
    assert_eq!(description["openapi"], Value::Null);
    assert_eq!(description["openapi_error"]["code"], "unreachable");
    assert!(description["commands"].as_array().is_some_and(|commands| !commands.is_empty()));
}

#[test]
fn the_help_describes_the_api_the_exit_statuses_security_and_examples() {
    let help = run(&["--help"]).success().stdout;
    for expected in [
        "administration API",
        "never",
        "joins a federation",
        "/v1",
        "{\"as_of\"",
        "{\"raw\", \"decoded\", \"error\"}",
        "OUTPUT.",
        "--json",
        "MICRORTI_CLI_FORMAT=json",
        "ERRORS.",
        "EXIT STATUS.",
        "6  conflict",
        "STREAMS.",
        "--seconds N",
        "--count N",
        "Ctrl-C",
        "SECURITY.",
        "--token-file FILE",
        "MICRORTI_TOKEN",
        "~/.microrti/tokens",
        "%LOCALAPPDATA%\\microrti\\tokens",
        "MICRORTI_TOKEN_DIRECTORY",
        "host_not_allowed",
        "HTTP_PROXY",
        "without --yes",
        "never prompts",
        "UPDATES.",
        "MICRORTI_NO_UPDATE_CHECK",
        "Examples:",
        "microrti-cli describe",
        "--rti <URL>",
        "--tls-trust-anchors <FILE>",
        "--tls-insecure",
        "--timeout <SECONDS>",
    ] {
        assert!(help.contains(expected), "`{expected}` is missing in the help:\n{help}");
    }
    // The federate-like commands are gone, and so is the password of the old connection options.
    for gone in ["monitor", "members", "--password", "--fom"] {
        assert!(!help.contains(gone), "`{gone}` is still in the help:\n{help}");
    }
    // The commands have their own help, with the kinds of events and the old monitor explained.
    let events = run(&["events", "--help"]).success().stdout;
    assert!(events.contains("federate_lost") && events.contains("service_exception"), "{events}");
    let watch = run(&["federation", "watch", "--help"]).success().stdout;
    assert!(watch.contains("replaces the old `monitor`") && watch.contains("dropped"), "{watch}");
    let ping = run(&["ping", "--help"]).success().stdout;
    assert!(ping.contains("--fedpro <ADDRESS>") && ping.contains("--password <PASSWORD>"), "{ping}");
}
