//! Names and messages made to act on the terminal of the operator, from a federate or from a server: no
//! text output lets a control character or a change of the direction of writing through.

use crate::common;

use common::{ApiServer, Options, Reply, Run, document, json, list, ndjson, ok, ok_list, run};
use serde_json::{Value, json};

/// Sets the title of a terminal, erases its screen, goes back to the start of the line, forges a line,
/// starts a sequence with a C1 character, and turns the direction of writing.
const HOSTILE: &str = "x\u{1b}]0;pwned\u{7}\u{1b}[2J\r\n\tforged\u{7f}\u{9b}31m\u{202e}gnp\u{2066}.";

/// The same, as the tool shows it.
const SHOWN: &str = "x\\u001b]0;pwned\\u0007\\u001b[2J\\r\\n\\tforged\\u007f\\u009b31m\\u202egnp\\u2066.";

/// Whether a terminal obeys `character`; the line ends of the tool itself aside.
fn obeyed(character: char) -> bool {
    character != '\n'
        && (character.is_control() || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

/// Checks that both outputs are safe, and that the hostile text is in one of them, written out.
#[track_caller]
fn check(run: Run) -> Run {
    for output in [&run.stdout, &run.stderr] {
        assert!(!output.contains(obeyed), "{run:#?}");
        assert!(!output.lines().any(|line| line.starts_with("\tforged")), "{run:#?}");
    }
    assert!(format!("{}{}", run.stdout, run.stderr).contains("\\u001b]0;pwned"), "{run:#?}");
    assert!(!run.stderr.contains("panicked"), "{run:#?}");
    run
}

/// A record with the hostile text under every key the commands read, and as a key.
fn record() -> Value {
    let mut record = json!({
        "value": {"raw": "00", "error": HOSTILE},
        "values": {"a": {"raw": HOSTILE, "error": HOSTILE}, HOSTILE: {"raw": "00", "decoded": {"text": HOSTILE}}},
        "last_value": {"value": {"raw": "00", "decoded": {"enumerator": {"name": HOSTILE, "int32": 1}}}},
        "federate": {"name": HOSTILE, "handle": 1},
        "request": {"kind": HOSTILE, "time": {"integer": HOSTILE}},
        "tag": "1b5b324a",
        "exception": {"kind": HOSTILE, "message": HOSTILE},
        "arguments": {"name": HOSTILE},
        "achieved": [HOSTILE, HOSTILE],
        "table": [{"name": HOSTILE, HOSTILE: [1, {"x": HOSTILE}], "z": 1}],
        "attributes": [{"name": HOSTILE, "handle": HOSTILE, "data_type": HOSTILE}],
        "object_classes": {"name": HOSTILE, "handle": 1, "attributes": [{"name": HOSTILE, "data_type": HOSTILE}]},
        "interaction_classes": [{"name": HOSTILE, "order": HOSTILE, "parameters": [{"name": HOSTILE}]}],
        HOSTILE: HOSTILE,
    });
    for key in [
        "seq",
        "time",
        "level",
        "kind",
        "message",
        "hint",
        "name",
        "type",
        "handle",
        "host",
        "session",
        "state",
        "peer",
        "label",
        "designator",
        "service",
        "class",
        "object",
        "timestamp",
        "direction",
        "result",
        "cause",
        "version",
        "total",
        "next_cursor",
        "count",
        "status",
        "detail",
        "federate_type",
    ] {
        record[key] = HOSTILE.into();
    }
    record
}

#[test]
fn a_name_in_a_table_is_one_word_in_its_column() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let items = json!([
        {"name": HOSTILE, "time_representation": "HLAinteger64Time", "federates": 3},
        {"name": "Chat", "time_representation": "HLAfloat64Time", "federates": 12},
    ]);
    server.on("GET", "/v1/federations", ok_list(&items.to_string()));
    let output = check(run(&options.args(&["federations", "list"])).success());
    let column = |word: &str| format!("{word:<width$}", width = SHOWN.len());
    assert_eq!(
        output.lines(),
        [
            format!("{}  TIME              FEDERATES  CREATED_AT", column("NAME")),
            format!("{}  HLAinteger64Time  3          -", column(SHOWN)),
            format!("{}  HLAfloat64Time    12         -", column("Chat")),
        ]
    );
}

#[test]
fn no_command_lets_a_server_write_to_the_terminal() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let one = record().to_string();
    let mut page = record();
    page["items"] = json!([record(), record()]);
    let page = page.to_string();
    let lines = format!("{one}\n{one}");
    for (command, method, path, reply) in [
        ("health", "GET", "/healthz", json(200, &one)),
        ("server info", "GET", "/v1/server", ok(&one)),
        ("server settings", "GET", "/v1/server/settings", ok(&one)),
        ("server env", "GET", "/v1/server/environment", ok(&one)),
        ("server auth", "GET", "/v1/server/authorization", ok(&one)),
        ("server log debug", "PUT", "/v1/server/log", ok(&one)),
        ("server dump", "GET", "/v1/server/dump", ok(&one)),
        ("events", "GET", "/v1/events", ok(&page)),
        ("events show 1", "GET", "/v1/events/1", ok(&one)),
        ("events --follow", "GET", "/v1/events/stream", ndjson(&[&lines])),
        ("sessions list", "GET", "/v1/sessions", ok_list(&format!("[{one}]"))),
        ("sessions show 5f0c2a9b13d4e877", "GET", "/v1/sessions/5f0c2a9b13d4e877", ok(&one)),
        ("federations list", "GET", "/v1/federations", ok_list(&format!("[{one}]"))),
        ("federation show F", "GET", "/v1/federations/F", ok(&one)),
        (
            "federation destroy F --yes",
            "DELETE",
            "/v1/federations/F",
            ok(&json!({"resigned": [HOSTILE]}).to_string()),
        ),
        ("federation fom F", "GET", "/v1/federations/F/fom", ok(&one)),
        ("federation modules F", "GET", "/v1/federations/F/fom/modules", ok_list(&format!("[{one}]"))),
        ("federation time F", "GET", "/v1/federations/F/time", ok(&page)),
        ("federation time F --follow --count 2 --interval 0.01", "GET", "/v1/federations/F/time", ok(&page)),
        ("federation sync-points F", "GET", "/v1/federations/F/sync-points", ok(&page)),
        ("federation objects F", "GET", "/v1/federations/F/objects", ok(&page)),
        ("federation object F 1", "GET", "/v1/federations/F/objects/1", ok(&one)),
        ("federation lost F", "GET", "/v1/federations/F/lost-federates", ok_list(&format!("[{one}]"))),
        ("federation diagnose-join F", "POST", "/v1/federations/F/diagnose-join", ok(&one)),
        ("federation watch F", "GET", "/v1/federations/F/traffic/stream", ndjson(&[&lines])),
        ("federates list F", "GET", "/v1/federations/F/federates", ok_list(&format!("[{one}]"))),
        ("federate show F 1", "GET", "/v1/federations/F/federates/1", ok(&one)),
        ("federate declarations F 1", "GET", "/v1/federations/F/federates/1/declarations", ok(&one)),
        ("federate ddm F 1", "GET", "/v1/federations/F/federates/1/ddm", ok(&one)),
        (
            "federate objects F 1",
            "GET",
            "/v1/federations/F/federates/1/known-objects",
            ok_list(&format!("[{one}]")),
        ),
        ("federate perf F 1", "GET", "/v1/federations/F/federates/1/performance", ok(&one)),
        ("federate exceptions F 1", "GET", "/v1/federations/F/federates/1/exceptions", ok(&page)),
        ("federate trace F 1 --off", "PUT", "/v1/federations/F/federates/1/trace", ok(&one)),
        ("trace-rules list", "GET", "/v1/trace-rules", ok_list(&format!("[{one}]"))),
        ("trace-rules add", "POST", "/v1/trace-rules", ok(&one)),
        ("api GET /v1/x", "GET", "/v1/x", ok(&one)),
        ("api GET /v1/x/stream", "GET", "/v1/x/stream", ndjson(&[&one])),
        ("describe", "GET", "/v1/openapi.json", json(200, &one)),
    ] {
        server.on(method, path, reply);
        let arguments: Vec<&str> = command.split(' ').collect();
        let output = check(run(&options.args(&arguments)));
        assert_eq!(output.code, Some(if command == "health" { 5 } else { 0 }), "{command}: {output:#?}");
        // What was refused comes from the server too.
        let refusal = json!({"error": {"code": HOSTILE, "message": HOSTILE, "hint": HOSTILE}});
        server.on(method, path, json(403, &refusal.to_string()));
        let output = check(run(&options.args(&arguments)));
        if !["health", "describe"].contains(&command) {
            let refused = format!("microrti-cli: {SHOWN}\nhint: {SHOWN}\n");
            assert_eq!((output.code, output.stderr), (Some(4), refused), "{command}");
        }
    }
    // The trace of a federate: its records, between two configurations.
    server.on("GET", "/v1/federations/F/federates/1/trace", ok(&one));
    server.on("PUT", "/v1/federations/F/federates/1/trace", ok(&one));
    server.on("GET", "/v1/federations/F/federates/1/trace/stream", ndjson(&[&lines]));
    check(run(&options.args(&["federate", "trace", "F", "1"])).success());
    // ping, and the records a stream has dropped.
    server.on("GET", "/healthz", json(200, r#"{"status":"ok"}"#));
    server.on("GET", "/v1/server", ok(&one));
    check(run(&options.args(&["ping"])).success());
    let dropped = json!({"kind": "dropped", "count": HOSTILE}).to_string();
    server.on("GET", "/v1/events/stream", ndjson(&[&dropped]));
    check(run(&options.args(&["events", "--follow"])).success());
}

#[test]
fn an_answer_that_is_not_the_api_does_not_reach_the_terminal() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    // A document, and an answer that is no JSON, without the help of the API.
    for (status, body) in
        [(200, HOSTILE.to_owned()), (500, format!("{{\"error\":{{\"message\":{:?}}}}}", HOSTILE))]
    {
        let reply = Reply::Full { status, content_type: "application/json".into(), body };
        server.on("GET", "/v1/server", reply);
        let output = run(&options.args(&["server", "info"])).exit(1);
        assert!(!output.stderr.contains(obeyed) && output.stdout.is_empty(), "{output:#?}");
    }
    // A list that is none, with the cursor of the server in the way.
    let page = json!({"items": [], "next_cursor": HOSTILE, "total": HOSTILE});
    server.on("GET", "/v1/events", ok(&page.to_string()));
    check(run(&options.args(&["events"])).success());
}

#[test]
fn words_of_the_command_line_are_written_out_too() {
    // A script that passes the name of a federate on.
    for arguments in [
        &["federate", "show", "F", HOSTILE][..],
        &["federation", "destroy", HOSTILE],
        &["federation", HOSTILE],
        &["events", "--level", HOSTILE],
        &["--rti", HOSTILE, "server", "info"],
        &["ping", "--fedpro", HOSTILE, "--setting", HOSTILE],
    ] {
        let output = run(arguments);
        assert!(matches!(output.code, Some(1 | 2 | 5)), "{output:#?}");
        assert!(!output.stderr.contains(obeyed) && !output.stderr.is_empty(), "{output:#?}");
        assert!(!output.stdout.contains(obeyed), "{output:#?}");
    }
}

#[test]
fn json_and_documents_go_out_as_they_came() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/federations", ok_list(&json!([{"name": HOSTILE}]).to_string()));
    let output = run(&options.args(&["--json", "federations", "list"])).success();
    assert_eq!(output.json()["items"][0]["name"], HOSTILE);
    assert_eq!(output.stdout.lines().count(), 1, "{output:#?}");
    // JSON printed as text, indented, is the same document.
    let raw = list(&json!([{"name": HOSTILE}]).to_string());
    let output = check(run(&options.args(&["api", "GET", "/v1/federations"])).success());
    assert_eq!(output.json(), serde_json::from_str::<Value>(&raw).unwrap());
    // A document that no terminal reads, octet for octet: no line end is added, changed or removed.
    for xml in ["<a>\r\n\t\u{1b}[2J\u{9b}\u{202e}</a>", "<a/>\n\n"] {
        server.on("GET", "/v1/federations/F/fom", document("application/xml", xml));
        server.on("GET", "/v1/federations/F/fom/modules/1", document("application/xml", xml));
        for command in ["federation fom F --xml", "federation module F 1", "api GET /v1/federations/F/fom"] {
            let arguments: Vec<&str> = command.split(' ').collect();
            assert_eq!(run(&options.args(&arguments)).success().stdout, xml, "{command}");
        }
    }
}
