//! Every exit status, the error on the standard error (text and `--json`), and the actions that refuse to
//! run without `--yes`.

use crate::common;

use std::time::Duration;

use common::{ApiServer, ClosedPort, Options, Reply, error, json, ok, run, run_with};
use serde_json::json;

#[test]
fn api_errors_choose_the_exit_status_and_are_printed_with_their_hint() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    for (status, code, exit) in [
        (400, "invalid_parameter", 2),
        (400, "bad_request", 2),
        (401, "unauthenticated", 4),
        (403, "forbidden", 4),
        (403, "origin_not_allowed", 4),
        (403, "host_not_allowed", 4),
        (404, "federation_not_found", 3),
        (404, "not_found", 3),
        (409, "federates_currently_joined", 6),
        (409, "conflict", 6),
        (429, "rate_limited", 1),
        (500, "internal", 1),
    ] {
        server.on("GET", "/v1/federations/Restaurant", error(status, code, "it went wrong", Some("do this")));
        let output = run(&options.args(&["federation", "show", "Restaurant"])).exit(exit);
        assert_eq!(output.stdout, "", "{code}");
        // The hint of the API; the one of a 401 is about an HTTP header, and the tool says where its token
        // comes from instead.
        let hint = match code {
            "unauthenticated" => format!(
                "give a token with --token-file FILE or the environment variable MICRORTI_TOKEN: the server \
                 does not accept the one that comes from --token-file {}",
                options.token.text()
            ),
            _ => "do this".to_owned(),
        };
        assert_eq!(output.stderr, format!("microrti-cli: it went wrong\nhint: {hint}\n"), "{code}");
        // With --json, the error object of the API, unchanged, on the standard error.
        let output = run(&options.args(&["--json", "federation", "show", "Restaurant"])).exit(exit);
        assert_eq!(output.stdout, "", "{code}");
        assert_eq!(
            output.json_error(),
            json!({"error": {"code": code, "message": "it went wrong", "hint": "do this"}}),
            "{code}"
        );
    }
    // The command that helps is said too, after the hint.
    let helped = json!({"error": {"code": "federates_currently_joined", "message": "two are joined",
        "hint": "resign them", "command": "microrti-cli federation destroy F --force"}});
    server.on("GET", "/v1/federations/Helped", common::json(409, &helped.to_string()));
    let output = run(&options.args(&["federation", "show", "Helped"])).exit(6);
    assert_eq!(
        output.stderr,
        "microrti-cli: two are joined\nhint: resign them\ncommand: microrti-cli federation destroy F --force\n"
    );
    let output = run(&options.args(&["--json", "federation", "show", "Helped"])).exit(6);
    assert_eq!(output.json_error(), helped);
    // MICRORTI_CLI_FORMAT=json is --json.
    let output =
        run_with(&options.args(&["federation", "show", "Restaurant"]), &[("MICRORTI_CLI_FORMAT", "json")]);
    assert_eq!(output.exit(1).json_error()["error"]["code"], "internal");
    run_with(&options.args(&["federation", "show", "Restaurant"]), &[("MICRORTI_CLI_FORMAT", "yaml")])
        .exit(2);
}

#[test]
fn the_tool_adds_a_hint_when_the_api_gives_none() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/server", error(401, "unauthenticated", "no token", None));
    let output = run(&options.args(&["server", "info"])).exit(4);
    assert!(
        output
            .stderr
            .contains("hint: give a token with --token-file FILE or the environment variable MICRORTI_TOKEN"),
        "{output:#?}"
    );
    server.on("POST", "/v1/server/shutdown", error(403, "forbidden", "the reader token cannot act", None));
    let output = run(&options.args(&["server", "shutdown", "--yes"])).exit(4);
    assert!(output.stderr.contains("hint: this needs the admin token"), "{output:#?}");
    server.on(
        "DELETE",
        "/v1/federations/Restaurant",
        error(409, "federates_currently_joined", "federates 1, 2 are joined", None),
    );
    let output = run(&options.args(&["federation", "destroy", "Restaurant", "--yes"])).exit(6);
    assert!(output.stderr.contains("microrti-cli: federates 1, 2 are joined\n"), "{output:#?}");
    assert!(output.stderr.contains("--force --resign-action"), "{output:#?}");
}

#[test]
fn answers_that_are_not_the_api_fail_with_1_and_a_clear_message() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    for (body, message) in [
        ("<html>not json</html>", "the answer is not JSON"),
        (r#"{"name":"microrti"}"#, "the answer has no `data`"),
        ("[1,2,3]", "the answer has no `data`"),
    ] {
        server.on("GET", "/v1/server", json(200, body));
        let output = run(&options.args(&["server", "info"])).exit(1);
        assert!(output.stderr.contains(message), "{body}: {output:#?}");
        let output = run(&options.args(&["--json", "server", "info"])).exit(1);
        assert_eq!(output.json_error()["error"]["code"], "invalid_response", "{body}");
    }
    // A list that is not a list.
    server.on("GET", "/v1/federations", ok(r#"{"name":"oops"}"#));
    let output = run(&options.args(&["federations", "list"])).exit(1);
    assert!(output.stderr.contains("is not a list"), "{output:#?}");
    // An error status without an error object: the status speaks.
    server.on(
        "GET",
        "/v1/server",
        Reply::Full { status: 503, content_type: "text/plain".into(), body: "busy".into() },
    );
    let output = run(&options.args(&["server", "info"])).exit(1);
    assert!(output.stderr.contains("the server answered HTTP 503"), "{output:#?}");
    // A route the server does not have.
    server.on(
        "GET",
        "/v1/server",
        Reply::Full { status: 404, content_type: "text/plain".into(), body: "".into() },
    );
    let output = run(&options.args(&["server", "info"])).exit(3);
    assert!(output.stderr.contains("[admin] listen"), "{output:#?}");
}

#[test]
fn a_server_that_cannot_be_reached_gives_5() {
    let closed = ClosedPort::new();
    let url = format!("http://127.0.0.1:{}", closed.number());
    let output = run(&["--rti", &url, "federations", "list"]).exit(5);
    assert!(output.stderr.contains("connection refused"), "{output:#?}");
    assert!(output.stderr.contains("hint: is the server running"), "{output:#?}");
    let output = run(&["--rti", &url, "--json", "server", "info"]).exit(5);
    assert_eq!(output.json_error()["error"]["code"], "unreachable");
    // health says no with 5, whatever the reason.
    run(&["--rti", &url, "health"]).exit(5);

    // A server that does not answer within --timeout.
    let server = ApiServer::start();
    server.on("GET", "/v1/server", Reply::Silence { hold: Duration::from_secs(20) });
    let output = run(&["--rti", &server.url(), "--timeout", "0.5", "server", "info"]).exit(5);
    assert!(output.stderr.contains("no answer within 0.5 s"), "{output:#?}");
    assert!(output.elapsed < Duration::from_secs(10), "{:?}", output.elapsed);
    // A server that is not an HTTP server.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            use std::io::{Read, Write};
            let mut stream = stream;
            // The request is read first: Windows resets a connection closed with data left to read, and the
            // client may then lose the answer.
            let _ = stream.read(&mut [0; 4096]);
            let _ = stream.write_all(b"\x00\x00\x00\x10not http at all\r\n\r\n");
        }
    });
    let output = run(&["--rti", &format!("http://{address}"), "server", "info"]).exit(5);
    assert!(output.stderr.contains("does not answer in HTTP"), "{output:#?}");
}

#[test]
fn health_is_0_or_5() {
    let server = ApiServer::start();
    server.on("GET", "/healthz", json(200, r#"{"status":"ok"}"#));
    let output = run(&["--rti", &server.url(), "health"]).success();
    assert_eq!(output.stdout, "ok\n");
    for reply in [
        json(200, r#"{"status":"starting"}"#),
        json(200, "not json"),
        error(500, "internal", "broken", None),
        error(401, "unauthenticated", "health needs no token, but this server says so", None),
    ] {
        server.on("GET", "/healthz", reply.clone());
        run(&["--rti", &server.url(), "health"]).exit(5);
    }
}

#[test]
fn a_wrong_command_line_gives_2() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    for arguments in [
        &["nonsense"][..],
        &["federation"],
        &["federation", "show"],
        &["federate", "show", "Restaurant", "Waiter"],
        &["federate", "resign", "Restaurant", "2", "--yes"],
        &["federate", "resign", "Restaurant", "2", "--yes", "--resign-action", "explode"],
        &["federation", "destroy", "Restaurant", "--yes", "--force"],
        &["federation", "destroy", "Restaurant", "--yes", "--resign-action", "no_action"],
        &["events", "--level", "debug"],
        &["events", "--seconds", "3"],
        &["events", "--follow", "--seconds", "0"],
        &["federation", "watch", "Restaurant", "--kind", "reflect"],
        &["federation", "time", "Restaurant", "--follow", "--interval", "0"],
        &["--timeout", "0", "server", "info"],
        &["--timeout", "1e30", "server", "info"],
        &["--timeout", "NaN", "server", "info"],
        &["--tls-insecure", "--tls-trust-anchors", "x.pem", "server", "info"],
    ] {
        run(&options.args(arguments)).exit(2);
    }
    // --rti is the administration API, not a Federate Protocol address.
    let output = run(&["--rti", "tcp://localhost:15164", "server", "info"]).exit(2);
    assert!(output.stderr.contains("is not the URL of an administration API"), "{output:#?}");
    assert!(output.stderr.contains("ping --fedpro"), "{output:#?}");
    let output =
        run(&["--rti", "http://localhost:15170", "--tls-trust-anchors", "x.pem", "server", "info"]).exit(2);
    assert!(output.stderr.contains("--tls-trust-anchors needs an https:// URL"), "{output:#?}");
    assert!(
        server.requests().is_empty(),
        "nothing is asked with a wrong command line: {:#?}",
        server.requests()
    );

    // With --json, the parser's complaint is an error object too.
    let output = run(&options.args(&["--json", "federation", "show"])).exit(2);
    let error = output.json_error();
    assert_eq!(error["error"]["code"], "usage");
    assert!(error["error"]["message"].as_str().unwrap().contains("<FEDERATION>"), "{error}");
    // Without a command, the usage.
    let output = run(&[]).exit(2);
    assert!(output.stderr.contains("Usage: microrti-cli"), "{output:#?}");
    // Help and version are no errors.
    assert!(run(&["--help"]).success().stdout.contains("EXIT STATUS"));
    assert!(run(&["--version"]).success().stdout.starts_with("microrti-cli "));
}

#[test]
fn actions_refuse_to_run_without_yes() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    for arguments in [
        &["server", "shutdown"][..],
        &["server", "shutdown", "--grace", "5"],
        &["sessions", "close", "5f0c2a9b13d4e877"],
        &["federation", "destroy", "Restaurant"],
        &["federation", "destroy", "Restaurant", "--force", "--resign-action", "no_action"],
        &["federate", "resign", "Restaurant", "2", "--resign-action", "no_action"],
    ] {
        let output = run(&options.args(arguments)).exit(2);
        assert!(output.stderr.starts_with("microrti-cli: refusing to "), "{arguments:?}: {output:#?}");
        assert!(output.stderr.contains("without --yes\nhint: "), "{arguments:?}: {output:#?}");
        let output = run(&options.args(&[&["--json"], arguments].concat())).exit(2);
        assert_eq!(output.json_error()["error"]["code"], "usage", "{arguments:?}");
    }
    assert!(server.requests().is_empty(), "no action without --yes: {:#?}", server.requests());
    // The reads need no --yes.
    server.on("GET", "/v1/federations/Restaurant", ok(r#"{"name":"Restaurant"}"#));
    run(&options.args(&["federation", "show", "Restaurant"])).success();
}

#[test]
fn a_federate_name_that_does_not_exist_gives_3() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations/Restaurant/federates",
        common::ok_list(r#"[{"handle":1,"name":"Cook"}]"#),
    );
    let output = run(&options.args(&["federate", "show", "Restaurant", "Waiter", "--by-name"])).exit(3);
    assert!(output.stderr.contains("federation Restaurant has no federate named Waiter"), "{output:#?}");
    assert!(output.stderr.contains("hint: microrti-cli federates list Restaurant"), "{output:#?}");
    let output =
        run(&options.args(&["--json", "federate", "show", "Restaurant", "Waiter", "--by-name"])).exit(3);
    assert_eq!(output.json_error()["error"]["code"], "federate_not_found");
}

#[test]
fn a_tool_whose_output_nobody_reads_ends_without_a_panic() {
    use std::process::Stdio;
    // `tool 2>&1 | head -0`: an error to report, and both outputs closed.
    let closed = ClosedPort::new();
    let url = format!("http://127.0.0.1:{}", closed.number());
    let mut child = common::command(&["--rti", &url, "federations", "list"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the tool");
    drop(child.stdout.take());
    drop(child.stderr.take());
    let deadline = std::time::Instant::now() + common::WAIT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        assert!(std::time::Instant::now() < deadline, "the tool did not end");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(status.code(), Some(5));
}
