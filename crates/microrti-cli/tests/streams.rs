//! Streams and polls: bounded by `--count` and `--seconds` on both sides, ended by the server, by Ctrl-C or
//! by a closed output; JSON lines and Server-Sent Events; records dropped by the server; values decoded.

use crate::common;

use std::io::{BufRead, BufReader};
use std::process::Stdio;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use common::{ApiServer, Options, Reply, WAIT, ndjson, ndjson_open, ok, ok_list, run};
use serde_json::json;

const SODA: &str = r#"{"seq":1,"kind":"update","time":"2026-12-08T10:00:00Z","federate":2,"object":"101",
    "class":"Food.Drink.Soda","timestamp":null,"tag":"726f756e642033",
    "values":{"Flavor":{"raw":"00000065","decoded":{"enumerator":{"name":"Cola","int32":101}}},
              "NumberCups":{"raw":"00000003","decoded":{"int32":3}}}}"#;
const SERVED: &str = r#"{"seq":2,"kind":"interaction","time":"2026-12-08T10:00:01Z","class":"CustomerTransactions.FoodServed",
    "federate":2,"parameters":{"TimelinessOk":{"raw":"01","decoded":{"boolean":true}},
                               "Note":{"raw":"0a0b","error":"not an HLAunicodeString"}},
    "timestamp":{"integer":"12"},"tag":""}"#;
const REGISTER: &str = r#"{"seq":3,"kind":"register","time":"t","object":"102","name":"HLAobjectInstance102","class":"Food.Drink.Water","federate":2}"#;
const DELETE: &str = r#"{"seq":4,"kind":"delete","time":"t","object":"101","federate":2,"timestamp":null}"#;
const DROPPED: &str = r#"{"seq":5,"kind":"dropped","count":7}"#;
const TAKE_ORDER: &str = r#"{"seq":6,"kind":"directed_interaction","time":"t","federate":2,"class":"ServerAction.TakeOrder",
    "object":"103","timestamp":null,"tag":"","parameters":{"Table":{"raw":"00000004","decoded":{"int32":4}}}}"#;

/// A record on one line, its keys in their order, as the server sends it.
fn line(record: &str) -> String {
    let line: String = record.lines().map(str::trim).collect();
    serde_json::from_str::<serde_json::Value>(&line).expect("a record");
    line
}

#[test]
fn watch_stops_at_the_count_and_asks_the_server_to_stop_there_too() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let records = [line(SODA), line(SERVED), line(REGISTER)];
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson_open(&records));
    let output = run(&options.args(&[
        "--json",
        "federation",
        "watch",
        "Restaurant",
        "--class",
        "Food.Drink",
        "--class",
        "CustomerTransactions",
        "--kind",
        "update,interaction,directed_interaction",
        "--count",
        "2",
    ]))
    .success();
    assert!(output.elapsed < Duration::from_secs(10), "{:?}", output.elapsed);
    assert_eq!(
        output.json_lines(),
        [serde_json::from_str::<serde_json::Value>(SODA).unwrap(), serde_json::from_str(SERVED).unwrap()]
    );
    let request = server.only();
    assert_eq!(
        request.target,
        "/v1/federations/Restaurant/traffic/stream?class=Food.Drink&class=CustomerTransactions&kind=update%2Cinteraction%2Cdirected_interaction&max_records=2"
    );
    assert_eq!(request.header("accept"), Some("application/x-ndjson, text/event-stream;q=0.5"));
    assert_eq!(request.header("authorization"), Some(format!("Bearer {}", common::TOKEN).as_str()));
}

#[test]
fn watch_stops_after_the_seconds_even_when_nothing_comes() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson_open(&[]));
    let output = run(&options.args(&["federation", "watch", "Restaurant", "--seconds", "0.5"])).success();
    assert!(output.elapsed >= Duration::from_millis(500), "{:?}", output.elapsed);
    assert!(output.elapsed < Duration::from_secs(10), "{:?}", output.elapsed);
    assert_eq!(output.stdout, "");
    assert_eq!(server.only().target, "/v1/federations/Restaurant/traffic/stream?max_seconds=0.5");
}

#[test]
fn watch_shows_values_decoded_and_ends_with_the_stream() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let records = [line(SODA), line(DROPPED), line(SERVED), line(REGISTER), line(DELETE), line(TAKE_ORDER)];
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson(&records));
    let output = run(&options.args(&["federation", "watch", "Restaurant"])).success();
    assert_eq!(
        output.lines(),
        [
            r#"update      object=101 class=Food.Drink.Soda federate=2 tag="round 3" Flavor=Cola(101) NumberCups=3"#,
            "interaction class=CustomerTransactions.FoodServed federate=2 timestamp=12 TimelinessOk=true Note=0x0a0b (not an HLAunicodeString)",
            "register    object=102 name=HLAobjectInstance102 class=Food.Drink.Water federate=2",
            "delete      object=101 federate=2",
            // A directed interaction names the object instance it is sent to.
            "directed_interaction class=ServerAction.TakeOrder object=103 federate=2 Table=4",
        ]
    );
    assert_eq!(output.stderr.trim(), "microrti-cli: the server dropped 7 records: this reader was too slow");

    // As JSON, the report of dropped records is a record of the stream, but it does not count.
    let output =
        run(&options.args(&["--json", "federation", "watch", "Restaurant", "--count", "2"])).success();
    let kinds: Vec<String> =
        output.json_lines().iter().map(|record| record["kind"].as_str().unwrap().to_owned()).collect();
    assert_eq!(kinds, ["update", "dropped", "interaction"]);
}

#[test]
fn server_sent_events_are_read_too() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let events = [
        ": keep-alive\n\n".to_owned(),
        "id: 17\nevent: federate_joined\ndata: {\"level\":\"info\",\"message\":\"federate Waiter joined Restaurant\"}\n\n".to_owned(),
        "id: 18\nevent: federate_lost\ndata: {\"level\":\"warn\",\n".to_owned(),
        "data: \"message\":\"federate Cook lost\",\"hint\":\"see its session\"}\n\n".to_owned(),
    ];
    server.on(
        "GET",
        "/v1/events/stream",
        Reply::Stream {
            content_type: "text/event-stream".into(),
            chunks: events.to_vec(),
            pause: Duration::ZERO,
            hold: None,
        },
    );
    let output = run(&options.args(&["--json", "events", "--follow"])).success();
    assert_eq!(
        output.json_lines(),
        [
            json!({"seq": 17, "kind": "federate_joined", "level": "info", "message": "federate Waiter joined Restaurant"}),
            json!({"seq": 18, "kind": "federate_lost", "level": "warn", "message": "federate Cook lost", "hint": "see its session"}),
        ]
    );
}

#[test]
fn events_follow_shows_the_host_an_event_is_about() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let refused = r#"{"seq":17,"kind":"access_refused","time":"T1","level":"warn","message":"refused","host":"192.0.2.7","hint":"see the tokens"}"#;
    let action =
        r#"{"seq":18,"kind":"admin_action","time":"T2","level":"info","message":"log filter","host":"::1"}"#;
    let started = r#"{"seq":19,"kind":"server_started","time":"T3","level":"info","message":"started"}"#;
    server.on("GET", "/v1/events/stream", ndjson(&[refused, action, started]));
    let output = run(&options.args(&["events", "--follow"])).success();
    assert_eq!(
        output.lines(),
        [
            "17 T1 warn  access_refused refused (host: 192.0.2.7) (hint: see the tokens)",
            "18 T2 info  admin_action log filter (host: ::1)",
            "19 T3 info  server_started started",
        ]
    );
}

#[test]
fn events_follow_passes_the_filters_and_applies_them() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let joined = r#"{"seq":17,"kind":"federate_joined","time":"T1","level":"info","message":"Waiter joined","federation":"Restaurant","session":"5f0c2a9b13d4e877","host":null,"federate":{"handle":2,"name":"Waiter"},"hint":null}"#;
    let lost = r#"{"seq":18,"kind":"federate_lost","time":"T2","level":"warn","message":"Cook lost","federation":"Restaurant","session":"5f0c2a9b13d4e878","host":null,"federate":{"handle":4,"name":"Cook"},"hint":"check the network"}"#;
    let other = r#"{"seq":19,"kind":"federate_lost","time":"T3","level":"warn","message":"Bob lost","federation":"Chat","session":null,"host":null,"federate":{"handle":4,"name":"Bob"},"hint":null}"#;
    server.on("GET", "/v1/events/stream", ndjson(&[joined, lost, other]));
    let output = run(&options.args(&[
        "events",
        "--follow",
        "--level",
        "warn",
        "--federation",
        "Restaurant",
        "--since",
        "16",
        "--seconds",
        "5",
    ]))
    .success();
    // The server here ignores the filters; the tool still shows only what was asked for.
    assert_eq!(output.lines(), ["18 T2 warn  federate_lost Cook lost (hint: check the network)"]);
    assert_eq!(
        server.only().target,
        "/v1/events/stream?since=16&level=warn&federation=Restaurant&max_seconds=5"
    );

    server.clear();
    let output =
        run(&options.args(&["--json", "events", "--follow", "--kind", "federate_joined", "--count", "1"]))
            .success();
    assert_eq!(output.json_lines().len(), 1);
    assert_eq!(output.json_lines()[0]["seq"], 17);
    assert_eq!(server.only().target, "/v1/events/stream?kind=federate_joined&max_records=1");
    let output =
        run(&options.args(&["--json", "events", "--follow", "--session", "5f0c2a9b13d4e878"])).success();
    assert_eq!(
        output.json_lines().iter().map(|event| event["seq"].as_u64().unwrap()).collect::<Vec<_>>(),
        [18]
    );
}

#[test]
fn a_stream_that_breaks_its_format_fails_with_1() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson(&[&line(SODA), "this is not json"]));
    let output = run(&options.args(&["--json", "federation", "watch", "Restaurant"])).exit(1);
    assert_eq!(output.json_lines().len(), 1, "the record before the fault is printed");
    assert_eq!(output.json_error()["error"]["code"], "invalid_response");
    // An error status instead of a stream.
    server.on(
        "GET",
        "/v1/federations/Nowhere/traffic/stream",
        common::error(404, "federation_not_found", "no federation Nowhere", None),
    );
    run(&options.args(&["federation", "watch", "Nowhere"])).exit(3);
}

/// Starts the tool and hands its standard output over line by line.
fn spawn(arguments: &[&str]) -> (std::process::Child, mpsc::Receiver<String>) {
    let mut child = common::command(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the tool");
    let stdout = child.stdout.take().expect("stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                return;
            }
        }
    });
    (child, receiver)
}

fn wait_for_exit(child: &mut std::process::Child, within: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + within;
    loop {
        if let Some(status) = child.try_wait().expect("wait") {
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            panic!("the tool did not end within {within:?}");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn ctrl_c_ends_a_stream_with_0() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson_open(&[&line(SODA)]));
    let (mut child, lines) = spawn(&options.args(&["--json", "federation", "watch", "Restaurant"]));
    let first = lines.recv_timeout(WAIT).expect("the first record");
    assert_eq!(serde_json::from_str::<serde_json::Value>(&first).unwrap()["object"], "101");
    let interrupted =
        std::process::Command::new("kill").args(["-INT", &child.id().to_string()]).status().expect("kill");
    assert!(interrupted.success());
    let status = wait_for_exit(&mut child, Duration::from_secs(10));
    assert_eq!(status.code(), Some(0));
}

#[test]
fn a_stream_whose_output_nobody_reads_ends_without_a_panic() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let records: Vec<String> = (0..2000)
        .map(|seq| format!(r#"{{"seq":{seq},"kind":"delete","object":{seq},"federate":2}}"#))
        .collect();
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    server.on("GET", "/v1/federations/Restaurant/traffic/stream", ndjson_open(&records));
    let mut child = common::command(&options.args(&["federation", "watch", "Restaurant"]))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the tool");
    drop(child.stdout.take());
    let mut stderr = child.stderr.take().expect("stderr");
    let status = wait_for_exit(&mut child, WAIT);
    let mut errors = String::new();
    std::io::Read::read_to_string(&mut stderr, &mut errors).unwrap();
    assert_eq!(status.code(), Some(0), "{errors}");
    assert!(!errors.contains("panicked"), "{errors}");
}

#[test]
fn time_and_perf_follow_by_polling() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let row = r#"[{"handle":1,"name":"Waiter","regulating":true,"constrained":false,"logical_time":{"integer":"10"},"lookahead":{"integer":"1"},
        "state":"granted","grants":"7"}]"#;
    server.on("GET", "/v1/federations/Restaurant/time", ok_list(row));
    let output = run(&options.args(&[
        "--json",
        "federation",
        "time",
        "Restaurant",
        "--follow",
        "--interval",
        "0.05",
        "--count",
        "3",
    ]))
    .success();
    assert_eq!(output.json_lines().len(), 3);
    // `--json` is the ProtoJSON of the API unchanged.
    assert_eq!(output.json_lines()[2]["items"][0]["logical_time"], serde_json::json!({"integer": "10"}));
    assert_eq!(server.requests().len(), 3);

    let output = run(&options.args(&[
        "federation",
        "time",
        "Restaurant",
        "--follow",
        "--interval",
        "0.05",
        "--count",
        "2",
    ]))
    .success();
    let lines = output.lines();
    assert_eq!(lines[0], "2026-12-08T10:00:00Z (revision 42)");
    assert!(lines[1].starts_with("HANDLE  NAME"), "{lines:?}");
    assert_eq!(lines[3], "", "a blank line between two polls: {lines:?}");
    assert_eq!(lines[4], "2026-12-08T10:00:00Z (revision 42)");

    // --seconds ends the polls; how many fit in that time depends on the load of the machine.
    server.on("GET", "/v1/federations/Restaurant/federates/2/performance", ok(r#"{"totals":{"calls":50}}"#));
    server.clear();
    let output = run(&options.args(&[
        "--json",
        "federate",
        "perf",
        "Restaurant",
        "2",
        "--follow",
        "--interval",
        "0.05",
        "--seconds",
        "0.3",
    ]))
    .success();
    assert!(output.elapsed >= Duration::from_millis(300), "{output:#?}");
    let polls = output.json_lines();
    assert!(!polls.is_empty() && polls.iter().all(|poll| poll["totals"]["calls"] == 50), "{output:#?}");
    assert_eq!(server.requests().len(), polls.len());
}

#[test]
fn a_trace_to_this_command_puts_the_configuration_of_before_back() {
    let server = ApiServer::start();
    let options = Options::new(&server);
    let path = "/v1/federations/Restaurant/federates/2/trace";
    let before =
        r#"{"enabled":true,"services":["RegisterObjectInstance"],"callbacks":true,"destination":"file"}"#;
    server.on("GET", path, ok(before));
    server.on("PUT", path, ok(r#"{"enabled":true}"#));
    let call = r#"{"seq":1,"time":"10:00:00","federate":2,"direction":"call","service":"UpdateAttributeValues",
        "arguments":{"object":{"handle":"101","class":"Food.Drink.Soda"},
                     "values":{"Flavor":{"raw":"00000065","decoded":{"enumerator":{"name":"Cola","int32":101}}}},
                     "tag":"726f756e642033"},
        "result":null,"exception":{"kind":"AttributeNotOwned","message":"Flavor"},"duration_us":120}"#;
    let callback = r#"{"seq":2,"time":"10:00:01","federate":2,"direction":"callback","service":"TimeAdvanceGrant",
        "arguments":{"time":"12"},"result":{},"exception":null,"duration_us":null}"#;
    server.on("GET", &format!("{path}/stream"), ndjson_open(&[&line(call), &line(callback)]));
    let output = run(&options.args(&[
        "federate",
        "trace",
        "Restaurant",
        "2",
        "--services",
        "UpdateAttributeValues",
        "--services",
        "group:time_management",
        "--count",
        "2",
    ]))
    .success();
    assert_eq!(
        output.lines(),
        [
            // The tag reads as in the traffic stream: text when it is printable.
            r#"10:00:00 call     UpdateAttributeValues object=handle=101 class=Food.Drink.Soda values=Flavor=Cola(101) tag="round 3" !! AttributeNotOwned: Flavor (120 us)"#,
            "10:00:01 callback TimeAdvanceGrant time=12 -> -",
        ]
    );
    assert!(output.stderr.contains("tracing federate 2 of Restaurant (stream)"), "{output:#?}");
    let requests = server.requests();
    let calls: Vec<(&str, &str)> =
        requests.iter().map(|request| (request.method.as_str(), request.target.as_str())).collect();
    assert_eq!(
        calls,
        [
            ("GET", path),
            ("PUT", path),
            ("GET", "/v1/federations/Restaurant/federates/2/trace/stream?max_records=2"),
            ("PUT", path),
        ]
    );
    assert_eq!(
        requests[1].json(),
        json!({"enabled": true, "services": ["UpdateAttributeValues", "group:time_management"], "callbacks": true, "destination": "stream"})
    );
    assert_eq!(requests[3].json(), serde_json::from_str::<serde_json::Value>(before).unwrap());

    // To both: the configuration stays.
    server.clear();
    run(&options.args(&["--json", "federate", "trace", "Restaurant", "2", "--to", "both", "--count", "1"]))
        .success();
    let methods: Vec<String> = server.requests().iter().map(|request| request.method.clone()).collect();
    assert_eq!(methods, ["GET", "PUT", "GET"]);
}
