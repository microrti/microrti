//! Every command against the test server of the administration API: the method, the path and query, the
//! body and the token it sends, and its JSON output, which is the `data` of the answer unchanged.

use crate::common;

use common::{ApiServer, Options, Reply, TOKEN, document, envelope, ndjson, ok, ok_list, run, run_with};
use serde_json::{Value, json};

/// One command: what it must send and what the server answers.
struct Case {
    arguments: &'static [&'static str],
    method: &'static str,
    target: &'static str,
    body: Option<Value>,
    reply: Reply,
    /// The JSON the command prints.
    output: Value,
}

fn case(arguments: &'static [&'static str], method: &'static str, target: &'static str, data: &str) -> Case {
    let output = serde_json::from_str(data).expect("the data of a case is JSON");
    Case { arguments, method, target, body: None, reply: ok(data), output }
}

fn list_case(arguments: &'static [&'static str], target: &'static str, items: &str) -> Case {
    let reply = ok_list(items);
    let Reply::Full { body, .. } = &reply else { unreachable!() };
    let output = serde_json::from_str::<Value>(body).expect("JSON")["data"].clone();
    Case { arguments, method: "GET", target, body: None, reply, output }
}

impl Case {
    fn with_body(mut self, body: Value) -> Case {
        self.body = Some(body);
        self
    }
}

/// Runs `case` and checks the one request it makes, then its output.
fn check(server: &ApiServer, options: &Options, case: Case) {
    let path = case.target.split('?').next().unwrap();
    server.on(case.method, path, case.reply);
    server.clear();
    let mut arguments = options.args(&["--json"]);
    arguments.extend_from_slice(case.arguments);
    let output = run(&arguments).success();
    let request = server.only();
    assert_eq!(
        (request.method.as_str(), request.target.as_str()),
        (case.method, case.target),
        "{:?}",
        case.arguments
    );
    assert_eq!(
        request.header("authorization"),
        Some(format!("Bearer {TOKEN}").as_str()),
        "{:?}",
        case.arguments
    );
    match &case.body {
        Some(body) => {
            assert_eq!(&request.json(), body, "{:?}", case.arguments);
            assert_eq!(request.header("content-type"), Some("application/json"), "{:?}", case.arguments);
        }
        None => assert_eq!(request.body, "", "{:?}", case.arguments),
    }
    assert_eq!(output.json(), case.output, "{:?}", case.arguments);
    assert_eq!(output.stdout.lines().count(), 1, "one line: {:?}", case.arguments);
}

#[test]
fn server_commands_call_their_operation() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let info = r#"{"name":"microrti","version":"0.6.0","commit":null,"started_at":"2026-12-08T09:00:00Z",
        "uptime_seconds":12.5,"listeners":[{"transport":"admin","endpoint":"http://127.0.0.1:15170"}],
        "authorization":{"enabled":false,"authorizer":"HLAauthorizer"},
        "counts":{"sessions":3,"connected":2,"federates":2,"federations":1},
        "totals":{"sessions_opened":10,"sessions_lost":1,"calls":1234,"callbacks":2345},
        "log_level":"info","license":"Apache-2.0"}"#;
    let shutdown = Reply::Full {
        status: 202,
        content_type: "application/json".into(),
        body: r#"{"shutting_down":true}"#.into(),
    };
    for case in [
        case(&["server", "info"], "GET", "/v1/server", info),
        case(
            &["server", "settings"],
            "GET",
            "/v1/server/settings",
            r#"{"rid_file":null,"settings":[{"key":"rti_timeout_heart","value":180,"source":"default","runtime_changeable":false}]}"#,
        ),
        case(
            &["server", "env"],
            "GET",
            "/v1/server/environment",
            r#"{"host":{"name":"h","os":"macos","arch":"aarch64","cpus":8,"memory_bytes":null,"addresses":[]}}"#,
        ),
        case(
            &["server", "auth"],
            "GET",
            "/v1/server/authorization",
            r#"{"enabled":true,"authorizer":"HLAauthorizer","federations_with_own_password":["Restaurant"]}"#,
        ),
        case(
            &["server", "log", "microrti_fedpro=trace,info"],
            "PUT",
            "/v1/server/log",
            r#"{"filter":"microrti_fedpro=trace,info"}"#,
        )
        .with_body(json!({"filter": "microrti_fedpro=trace,info"})),
        case(
            &["server", "dump"],
            "GET",
            "/v1/server/dump",
            r#"{"server":{"name":"microrti"},"federations":[]}"#,
        ),
        Case {
            arguments: &["server", "shutdown", "--yes", "--grace", "5"],
            method: "POST",
            target: "/v1/server/shutdown",
            body: Some(json!({"grace_seconds": 5})),
            reply: shutdown.clone(),
            output: json!({"shutting_down": true}),
        },
        Case {
            arguments: &["server", "shutdown", "--yes"],
            method: "POST",
            target: "/v1/server/shutdown",
            body: Some(json!({})),
            reply: Reply::Full {
                status: 202,
                content_type: "application/json".into(),
                body: envelope(r#"{"shutting_down":true}"#),
            },
            output: json!({"shutting_down": true}),
        },
    ] {
        check(&server, &options, case);
    }
}

#[test]
fn health_events_and_sessions_call_their_operation() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let event = r#"{"seq":17,"time":"2026-12-08T10:00:00Z","level":"info","kind":"federate_joined",
        "message":"federate Waiter (type Waiter) joined Restaurant","host":"192.168.1.20","session":"5f0c2a9b13d4e877",
        "federation":"Restaurant","federate":{"handle":2,"name":"Waiter"},"details":{},"hint":null}"#;
    let page = format!(r#"{{"items":[{event}],"next_cursor":"c2","total":40}}"#);
    let session = r#"{"id":"5f0c2a9b13d4e877","transport":"tcp","peer":"192.168.1.20:53122","local":"0.0.0.0:15164",
        "state":"active","opened_at":"t","last_activity_at":"t","connected":true,
        "federate":{"federation":"Restaurant","handle":2,"name":"Waiter"}}"#;
    let detail = r#"{"id":"5f0c2a9b13d4e877","transport":"tcp","connected":true,"federate":null,
        "counters":{"messages_in":100,"messages_out":200,"bytes_in":5000,"bytes_out":9000,"calls":50,
                    "callbacks":120,"callback_responses":120,"heartbeats_in":10,"heartbeat_responses_out":10,"resumes":0},
        "queue":{"callbacks_waiting":0,"bytes_waiting":0,"callbacks_awaiting_response":0},"configuration":null}"#;
    let health = Reply::Full {
        status: 200,
        content_type: "application/json".into(),
        body: r#"{"status":"ok"}"#.into(),
    };
    for case in [
        Case {
            arguments: &["health"],
            method: "GET",
            target: "/healthz",
            body: None,
            reply: health,
            output: json!({"status": "ok"}),
        },
        case(
            &[
                "events",
                "--since",
                "7",
                "--level",
                "warn",
                "--kind",
                "federate_lost,session_lost",
                "--kind",
                "protocol_error",
                "--federation",
                "Le Bistro",
                "--federate",
                "2",
                "--session",
                "5F0C2A9B13D4E877",
                "--host",
                "10.0.0.1",
                "--limit",
                "5",
                "--cursor",
                "c1",
            ],
            "GET",
            "/v1/events?since=7&level=warn&kind=federate_lost%2Csession_lost%2Cprotocol_error&federation=Le%20Bistro&federate=2&session=5f0c2a9b13d4e877&host=10.0.0.1&limit=5&cursor=c1",
            &page,
        ),
        case(&["events"], "GET", "/v1/events", &page),
        case(&["events", "show", "17"], "GET", "/v1/events/17", event),
        list_case(
            &["sessions", "list", "--host", "10.0.0.1", "--federation", "Restaurant"],
            "/v1/sessions?host=10.0.0.1&federation=Restaurant&limit=1000",
            &format!("[{session}]"),
        ),
        case(&["sessions", "show", "5f0c2a9b13d4e877"], "GET", "/v1/sessions/5f0c2a9b13d4e877", detail),
        case(
            &["sessions", "close", "5f0c2a9b13d4e877", "--yes"],
            "DELETE",
            "/v1/sessions/5f0c2a9b13d4e877",
            r#"{"closed":true}"#,
        ),
    ] {
        check(&server, &options, case);
    }
}

#[test]
fn federation_commands_call_their_operation() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let time_row = r#"{"handle":1,"name":"Waiter","regulating":true,"constrained":true,"logical_time":{"integer":"10"},
        "lookahead":{"integer":"1"},"galt":{"integer":"11"},"lits":{"integer":"12"},"state":"granted","grants":"7",
        "asynchronous_delivery":false,"queues":{"receive_order":0,"timestamp_order":0}}"#;
    let object = r#"{"handle":"101","name":"HLAobjectInstance101","class":{"handle":7,"name":"Food.Drink.Soda"},
        "registered_by":{"federate":{"handle":2,"name":"Waiter"}},"attributes":[],"known_by":[]}"#;
    for case in [
        list_case(
            &["federations", "list"],
            "/v1/federations?limit=1000",
            r#"[{"name":"Restaurant","time_representation":"HLAinteger64Time","federates":3,"created_at":null,"created_by":null}]"#,
        ),
        case(
            &["federation", "show", "Café Bar"],
            "GET",
            "/v1/federations/Caf%C3%A9%20Bar",
            r#"{"name":"Café Bar","federates":[]}"#,
        ),
        case(
            &["federation", "destroy", "Restaurant", "--yes"],
            "DELETE",
            "/v1/federations/Restaurant",
            r#"{"destroyed":true,"resigned":[]}"#,
        ),
        case(
            &[
                "federation",
                "destroy",
                "Restaurant",
                "--yes",
                "--force",
                "--resign-action",
                "cancel_then_delete_then_divest",
            ],
            "DELETE",
            "/v1/federations/Restaurant?force=true&resign_action=cancel_then_delete_then_divest",
            r#"{"destroyed":true,"resigned":[1,2]}"#,
        ),
        case(
            &["federation", "fom", "Restaurant"],
            "GET",
            "/v1/federations/Restaurant/fom",
            r#"{"object_classes":[],"interaction_classes":[],"dimensions":[]}"#,
        ),
        list_case(
            &["federation", "modules", "Restaurant"],
            "/v1/federations/Restaurant/fom/modules?limit=1000",
            r#"[{"index":0,"designator":"RestaurantFOMmodule.xml","brought_by":{"service":"create","federate":null},"is_mim":false,"bytes":12345}]"#,
        ),
        list_case(
            &["federation", "time", "Restaurant"],
            "/v1/federations/Restaurant/time",
            &format!("[{time_row}]"),
        ),
        list_case(
            &["federation", "sync-points", "Restaurant"],
            "/v1/federations/Restaurant/sync-points",
            r#"[{"label":"ReadyToRun","tag":"","registered_by":1,"scope":"federation","achieved":[1],"pending":[2],"state":"announced"}]"#,
        ),
        case(
            &[
                "federation",
                "objects",
                "Restaurant",
                "--class",
                "Food.Drink",
                "--registered-by",
                "2",
                "--limit",
                "10",
                "--cursor",
                "c9",
            ],
            "GET",
            "/v1/federations/Restaurant/objects?class=Food.Drink&registered_by=2&limit=10&cursor=c9",
            r#"{"items":[],"total":0}"#,
        ),
        case(
            &["federation", "object", "Restaurant", "101"],
            "GET",
            "/v1/federations/Restaurant/objects/101",
            object,
        ),
        list_case(
            &["federation", "lost", "Restaurant"],
            "/v1/federations/Restaurant/lost-federates?limit=1000",
            r#"[{"handle":4,"name":"Cook","type":"Cook","host":"h","lost_at":"t","cause":"timeout"}]"#,
        ),
        case(
            &["federation", "diagnose-join", "Restaurant"],
            "POST",
            "/v1/federations/Restaurant/diagnose-join",
            r#"{"report":{"authorization":{"enabled":false}}}"#,
        )
        .with_body(json!({})),
        list_case(
            &["federates", "list", "Restaurant"],
            "/v1/federations/Restaurant/federates?limit=1000",
            r#"[{"handle":2,"name":"Waiter","type":"Waiter","host":"h","session":"00000000000000a1","joined_at":"t","regulating":false,"constrained":false}]"#,
        ),
    ] {
        check(&server, &options, case);
    }
}

#[test]
fn federate_commands_call_their_operation() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let base = "/v1/federations/Restaurant/federates/2";
    let trace = r#"{"enabled":true,"services":["UpdateAttributeValues","group:time_management"],"callbacks":false,"destination":"file","file":{"directory":"traces","files_to_keep":10,"max_file_size_mb":100}}"#;
    for case in [
        case(&["federate", "show", "Restaurant", "2"], "GET", base, r#"{"handle":2,"name":"Waiter"}"#),
        case(
            &["federate", "declarations", "Restaurant", "2", "--scope", "user"],
            "GET",
            "/v1/federations/Restaurant/federates/2/declarations?scope=user",
            r#"{"object_classes":[],"interaction_classes":[],"directed_interactions":[]}"#,
        ),
        case(
            &["federate", "declarations", "Restaurant", "2"],
            "GET",
            "/v1/federations/Restaurant/federates/2/declarations?scope=all",
            r#"{"object_classes":[]}"#,
        ),
        case(
            &["federate", "ddm", "Restaurant", "2"],
            "GET",
            "/v1/federations/Restaurant/federates/2/ddm",
            r#"{"regions":[]}"#,
        ),
        list_case(
            &["federate", "objects", "Restaurant", "2"],
            "/v1/federations/Restaurant/federates/2/known-objects?limit=1000",
            r#"[{"handle":"101","name":"o","registered_class":{"handle":7,"name":"Soda"},"known_class":{"handle":7,"name":"Soda"},"owned_attributes":[]}]"#,
        ),
        case(
            &["federate", "perf", "Restaurant", "2"],
            "GET",
            "/v1/federations/Restaurant/federates/2/performance",
            r#"{"totals":{"calls":50}}"#,
        ),
        list_case(
            &["federate", "exceptions", "Restaurant", "2"],
            "/v1/federations/Restaurant/federates/2/exceptions",
            r#"[{"time":"t","service":"UpdateAttributeValues","exception":"AttributeNotOwned","message":"m","hint":"h"}]"#,
        ),
        case(
            &["federate", "trace", "Restaurant", "2", "--off"],
            "PUT",
            "/v1/federations/Restaurant/federates/2/trace",
            r#"{"enabled":false}"#,
        )
        .with_body(json!({"enabled": false, "services": [], "callbacks": true, "destination": "stream"})),
        case(
            &[
                "federate",
                "resign",
                "Restaurant",
                "2",
                "--resign-action",
                "delete_objects_then_divest",
                "--yes",
            ],
            "POST",
            "/v1/federations/Restaurant/federates/2/resign",
            r#"{"resigned":true}"#,
        )
        .with_body(json!({"resign_action": "delete_objects_then_divest"})),
    ] {
        check(&server, &options, case);
    }

    // A trace to files: the configuration of before is read, the new one put and printed.
    server.on(
        "GET",
        "/v1/federations/Restaurant/federates/2/trace",
        ok(r#"{"enabled":false,"services":[],"callbacks":true,"destination":"stream"}"#),
    );
    server.on("PUT", "/v1/federations/Restaurant/federates/2/trace", ok(trace));
    server.clear();
    let output = run(&options.args(&[
        "--json",
        "federate",
        "trace",
        "Restaurant",
        "2",
        "--services",
        "UpdateAttributeValues,group:time_management",
        "--no-callbacks",
        "--to",
        "file",
    ]))
    .success();
    let requests = server.requests();
    let calls: Vec<(&str, &str)> =
        requests.iter().map(|request| (request.method.as_str(), request.target.as_str())).collect();
    assert_eq!(
        calls,
        [
            ("GET", "/v1/federations/Restaurant/federates/2/trace"),
            ("PUT", "/v1/federations/Restaurant/federates/2/trace")
        ]
    );
    assert_eq!(
        requests[1].json(),
        json!({"enabled": true, "services": ["UpdateAttributeValues", "group:time_management"], "callbacks": false, "destination": "file"})
    );
    assert_eq!(output.json(), serde_json::from_str::<Value>(trace).unwrap());
}

#[test]
fn trace_rule_commands_call_their_operation() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let rule = r#"{"id":3,"federation":"Restaurant","federate_name":"Waiter","config":{"enabled":true,"services":["group:time_management","JoinFederationExecution"],"callbacks":false,"destination":"file","file":{"directory":"traces","files_to_keep":10,"max_file_size_mb":100}},"created_at":"2026-12-11T09:00:00Z"}"#;
    for case in [
        list_case(&["trace-rules", "list"], "/v1/trace-rules?limit=1000", &format!("[{rule}]")),
        case(&["trace-rules", "add"], "POST", "/v1/trace-rules", rule).with_body(json!({
            "config": {"enabled": true, "services": [], "callbacks": true, "destination": "stream"},
        })),
        case(
            &[
                "trace-rules",
                "add",
                "--federation",
                "Restaurant",
                "--federate-name",
                "Waiter",
                "--federate-type",
                "W",
                "--services",
                "group:time_management,JoinFederationExecution",
                "--no-callbacks",
                "--to",
                "file",
            ],
            "POST",
            "/v1/trace-rules",
            rule,
        )
        .with_body(json!({
            "federation": "Restaurant",
            "federate_name": "Waiter",
            "federate_type": "W",
            "config": {
                "enabled": true,
                "services": ["group:time_management", "JoinFederationExecution"],
                "callbacks": false,
                "destination": "file",
            },
        })),
        case(&["trace-rules", "remove", "3"], "DELETE", "/v1/trace-rules/3", r#"{"removed":true}"#),
    ] {
        check(&server, &options, case);
    }

    // In text: a table, the rule added, and a line.
    let text = |arguments: &[&str]| run(&options.args(arguments)).success().stdout;
    let listed = text(&["trace-rules", "list"]);
    let mut lines = listed.lines();
    assert!(lines.next().unwrap().starts_with("RULE  FEDERATION  FEDERATE  TYPE  SERVICES"), "{listed}");
    assert!(
        lines.next().unwrap().starts_with("3     Restaurant  Waiter    -     group:time_management"),
        "{listed}"
    );
    assert!(text(&["trace-rules", "add"]).contains("created_at"));
    assert_eq!(text(&["trace-rules", "remove", "3"]), "trace rule 3 removed\n");
    run(&options.args(&["trace-rules", "remove", "three"])).exit(2);
}

#[test]
fn a_federate_is_found_by_name_with_by_name() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on(
        "GET",
        "/v1/federations/Restaurant/federates",
        ok_list(r#"[{"handle":1,"name":"Cook"},{"handle":2,"name":"Waiter"}]"#),
    );
    server.on("GET", "/v1/federations/Restaurant/federates/2", ok(r#"{"handle":2,"name":"Waiter"}"#));
    let output =
        run(&options.args(&["--json", "federate", "show", "Restaurant", "Waiter", "--by-name"])).success();
    let targets: Vec<String> = server.requests().into_iter().map(|request| request.target).collect();
    assert_eq!(
        targets,
        ["/v1/federations/Restaurant/federates?limit=1000", "/v1/federations/Restaurant/federates/2"]
    );
    assert_eq!(output.json(), json!({"handle": 2, "name": "Waiter"}));

    // An action says which federate it is for.
    server.on("POST", "/v1/federations/Restaurant/federates/2/resign", ok(r#"{"resigned":true}"#));
    server.clear();
    let resign =
        ["federate", "resign", "Restaurant", "Waiter", "--by-name", "--resign-action", "no_action", "--yes"];
    run(&options.args(&resign)).success();
    let requests = server.requests();
    assert_eq!(requests[1].json(), json!({"resign_action": "no_action", "federate_name": "Waiter"}));

    // In events and objects too.
    server.on("GET", "/v1/events", ok(r#"{"items":[],"total":0}"#));
    server.on("GET", "/v1/federations/Restaurant/objects", ok(r#"{"items":[],"total":0}"#));
    server.clear();
    run(&options.args(&["events", "--federation", "Restaurant", "--federate", "Cook", "--by-name"]))
        .success();
    run(&options.args(&["federation", "objects", "Restaurant", "--registered-by", "Waiter", "--by-name"]))
        .success();
    // The MOM instances, registered by the RTI, which is no federate to look up.
    run(&options.args(&["federation", "objects", "Restaurant", "--registered-by", "rti"])).success();
    let targets: Vec<String> = server.requests().into_iter().map(|request| request.target).collect();
    assert_eq!(
        targets,
        [
            "/v1/federations/Restaurant/federates?limit=1000",
            "/v1/events?federation=Restaurant&federate=1",
            "/v1/federations/Restaurant/federates?limit=1000",
            "/v1/federations/Restaurant/objects?registered_by=2",
            "/v1/federations/Restaurant/objects?registered_by=rti",
        ]
    );
}

#[test]
fn every_page_of_a_list_is_read() {
    let paged = PagedServer::start();
    let options = Options { url: paged.url.clone(), token: common::TempFile::new("token", TOKEN) };
    let output = run(&options.args(&["--json", "sessions", "list"])).success();
    assert_eq!(output.json(), json!({"items": [{"id": 1}, {"id": 2}, {"id": 3}], "total": 3}));
    assert_eq!(
        paged.targets(),
        ["/v1/sessions?limit=1000", "/v1/sessions?limit=1000&cursor=p2", "/v1/sessions?limit=1000&cursor=p3"]
    );
}

/// A server whose list of sessions has three pages, chosen by the cursor of the query.
struct PagedServer {
    url: String,
    targets: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl PagedServer {
    fn start() -> PagedServer {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let targets = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&targets);
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut reader = BufReader::new(stream);
                let mut line = String::new();
                if reader.read_line(&mut line).is_err() {
                    continue;
                }
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                        break;
                    }
                }
                let target = line.split_whitespace().nth(1).unwrap_or_default().to_owned();
                seen.lock().unwrap().push(target.clone());
                let data = if target.ends_with("cursor=p2") {
                    r#"{"items":[{"id":2}],"next_cursor":"p3","total":3}"#
                } else if target.ends_with("cursor=p3") {
                    r#"{"items":[{"id":3}],"total":3}"#
                } else {
                    r#"{"items":[{"id":1}],"next_cursor":"p2","total":3}"#
                };
                let body = envelope(data);
                let answer = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = reader.get_mut().write_all(answer.as_bytes());
            }
        });
        PagedServer { url, targets }
    }

    fn targets(&self) -> Vec<String> {
        self.targets.lock().unwrap().clone()
    }
}

#[test]
fn documents_are_printed_or_written_to_a_file() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let xml = "<?xml version=\"1.0\"?>\n<objectModel/>\n";
    server.on("GET", "/v1/federations/Restaurant/fom", document("application/xml", xml));
    server.on("GET", "/v1/federations/Restaurant/fom/modules/1", document("application/xml", xml));

    let output = run(&options.args(&["federation", "fom", "Restaurant", "--xml"])).success();
    assert_eq!(output.stdout, xml);
    let request = server.only();
    assert_eq!(request.target, "/v1/federations/Restaurant/fom?format=xml");
    assert_eq!(request.header("accept"), Some("application/xml"));

    let output = run(&options.args(&["--json", "federation", "module", "Restaurant", "1"])).success();
    assert_eq!(output.json(), json!({"module": xml}));

    let file = common::TempFile::new("module.xml", "");
    let output =
        run(&options.args(&["--json", "federation", "module", "Restaurant", "1", "--out", &file.text()]))
            .success();
    assert_eq!(std::fs::read_to_string(&file.path).unwrap(), xml);
    assert_eq!(output.json(), json!({"file": file.text(), "bytes": xml.len()}));
    let output =
        run(&options.args(&["federation", "module", "Restaurant", "1", "--out", &file.text()])).success();
    assert_eq!(output.stdout.trim(), format!("{} bytes written to {}", xml.len(), file.text()));
}

#[test]
fn ping_reads_the_health_probe_and_the_server() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/healthz", common::json(200, r#"{"status":"ok"}"#));
    server.on("GET", "/v1/server", ok(r#"{"name":"bench","version":"0.6.0"}"#));
    let output = run(&options.args(&["--json", "ping", "--count", "2"])).success();
    let targets: Vec<String> = server.requests().into_iter().map(|request| request.target).collect();
    assert_eq!(targets, ["/healthz", "/v1/server", "/healthz", "/v1/server"]);
    let answers = output.json_lines();
    assert_eq!(answers.len(), 2);
    for answer in answers {
        assert_eq!(
            (&answer["rti"], &answer["name"], &answer["version"]),
            (&json!(options.url), &json!("bench"), &json!("0.6.0"))
        );
        assert!(answer["healthz_ms"].as_f64().is_some_and(|ms| ms > 0.0), "{answer}");
        assert!(answer["server_ms"].as_f64().is_some_and(|ms| ms > 0.0), "{answer}");
    }
    let output = run(&options.args(&["ping"])).success();
    assert!(output.stdout.starts_with(&format!("{}: healthz ", options.url)), "{}", output.stdout);
    assert!(output.stdout.trim_end().ends_with("(bench 0.6.0)"), "{}", output.stdout);
}

#[test]
fn the_token_comes_from_the_file_or_the_environment_and_is_never_shown() {
    let server = ApiServer::start();
    server.on("GET", "/v1/server", ok(r#"{"name":"microrti"}"#));
    let url = server.url();
    // From the environment variable, trimmed.
    run_with(&["--rti", &url, "server", "info"], &[("MICRORTI_TOKEN", " from-env \n")]).success();
    assert_eq!(server.only().header("authorization"), Some("Bearer from-env"));
    // The file wins over the variable.
    server.clear();
    let file = common::TempFile::new("token", "from-file\n");
    run_with(
        &["--rti", &url, "--token-file", &file.text(), "server", "info"],
        &[("MICRORTI_TOKEN", "from-env")],
    )
    .success();
    assert_eq!(server.only().header("authorization"), Some("Bearer from-file"));
    // No token: no header.
    server.clear();
    run(&["--rti", &url, "server", "info"]).success();
    assert_eq!(server.only().header("authorization"), None);
    // MICRORTI_RTI is the default of --rti.
    server.clear();
    run_with(&["server", "info"], &[("MICRORTI_RTI", &url)]).success();
    assert_eq!(server.only().target, "/v1/server");
    // A refusal shows neither the token nor the header.
    server.on("GET", "/v1/server", common::error(401, "unauthenticated", "missing or unknown token", None));
    let refused = run(&["--rti", &url, "--token-file", &file.text(), "server", "info"]).exit(4);
    assert!(!refused.stderr.contains("from-file") && !refused.stdout.contains("from-file"), "{refused:#?}");
    // An empty or missing token file is a wrong command line.
    let empty = common::TempFile::new("empty-token", "\n");
    run(&["--rti", &url, "--token-file", &empty.text(), "server", "info"]).exit(2);
    run(&["--rti", &url, "--token-file", "/nonexistent/token", "server", "info"]).exit(2);
}

#[test]
fn api_calls_any_operation_and_prints_the_whole_answer() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let body = envelope(r#"{"filter":"debug"}"#);
    server.on("PUT", "/v1/server/log", common::json(200, &body));
    let output =
        run(&options.args(&["--json", "api", "put", "/v1/server/log", "--data", r#"{"filter":"debug"}"#]))
            .success();
    let request = server.only();
    assert_eq!((request.method.as_str(), request.target.as_str()), ("PUT", "/v1/server/log"));
    assert_eq!(request.json(), json!({"filter": "debug"}));
    assert_eq!(request.header("authorization"), Some(format!("Bearer {TOKEN}").as_str()));
    // The whole body, envelope included.
    assert_eq!(output.json(), serde_json::from_str::<Value>(&body).unwrap());

    // From a file, and a query string passed as written.
    server.on("GET", "/v1/events", ok(r#"{"items":[],"total":0}"#));
    server.clear();
    let file = common::TempFile::new("body.json", r#"{"a":1}"#);
    server.on("POST", "/v1/anything", ok("{}"));
    run(&options.args(&["api", "POST", "/v1/anything", "--data", &format!("@{}", file.text())])).success();
    run(&options.args(&["api", "GET", "/v1/events?level=error&limit=5"])).success();
    let requests = server.requests();
    assert_eq!(requests[0].json(), json!({"a": 1}));
    assert_eq!(requests[1].target, "/v1/events?level=error&limit=5");

    // A stream through api, bounded.
    server.on("GET", "/v1/events/stream", ndjson(&[r#"{"seq":1,"kind":"x"}"#, r#"{"seq":2,"kind":"y"}"#]));
    let output =
        run(&options.args(&["api", "GET", "/v1/events/stream?level=info", "--count", "1"])).success();
    assert_eq!(output.json_lines(), [json!({"seq": 1, "kind": "x"})]);

    // Bad uses.
    run(&options.args(&["api", "GET", "v1/server"])).exit(2);
    run(&options.args(&["api", "POST", "/v1/x", "--data", "{not json"])).exit(2);
    run(&options.args(&["api", "POST", "/v1/x", "--data", "@/nonexistent/body.json"])).exit(2);
    // Errors keep their exit status.
    run(&options.args(&["api", "GET", "/v1/nothing/here"])).exit(3);
}

#[test]
fn a_session_id_is_sixteen_hex_digits() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    for wrong in ["4", "5f0c2a9b13d4e87", "5f0c2a9b13d4e8770", "5f0c2a9b13d4e87g"] {
        let refused = run(&options.args(&["--json", "sessions", "show", wrong])).exit(2);
        assert_eq!(refused.json_error()["error"]["code"], "usage", "{refused:#?}");
        run(&options.args(&["sessions", "close", wrong, "--yes"])).exit(2);
        run(&options.args(&["events", "--session", wrong])).exit(2);
    }
    assert!(server.requests().is_empty(), "nothing is asked with a wrong id: {:#?}", server.requests());
}
