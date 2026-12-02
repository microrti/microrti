//! Scenario: the operator tool `microrti-cli` against a federation execution that a `restaurant waiter`
//! process populates: list, members, monitor (JSON and text), send, destroy and ping, over all four
//! transports, with the FOM module files given or with the current FDD read from the RTI.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{Process, RESTAURANT, RESTAURANT_FOM_FILE, TestRti, WAIT, cli, json, run};
use microrti::TransportKind;
use microrti_examples::restaurant::{
    BY_CASH, COFFEE, CUSTOMER_LEAVES, CUSTOMER_SEATED, CUSTOMER_TRANSACTIONS, DRINK, MAIN_COURSE_SERVED,
    SERVER, SODA, WATER, round_state,
};
use serde_json::{Value, json};

const FOM: &str = RESTAURANT_FOM_FILE;

/// Starts a waiter that serves until it is stopped and leaves the federation execution in place.
fn waiter(address: &str, federation: &str) -> Process {
    let arguments =
        ["waiter", "--rti", address, "--federation", federation, "--period-ms", "25", "--keep-federation"];
    let mut waiter = Process::spawn(RESTAURANT, &arguments);
    waiter.expect_line("the waiter being ready", |line| {
        line == "[Waiter] ready: 4 object instances registered"
    });
    waiter
}

/// The round a waiter event belongs to, from its tag `round N`.
fn round_of(event: &Value) -> u64 {
    let tag = event["tag"].as_str().unwrap_or_else(|| panic!("no tag in {event}"));
    tag.strip_prefix("round ")
        .and_then(|round| round.parse().ok())
        .unwrap_or_else(|| panic!("tag of {event}"))
}

fn stat(record: &microrti_examples::restaurant::ServiceStat) -> Value {
    json!({ "EntreeOk": record.entree_ok.0, "Veggy1Ok": record.veggy1_ok.0, "Veggy2Ok": record.veggy2_ok.0 })
}

/// Checks the decoded values of one event of the waiter against what the waiter sends in that round.
fn check_waiter_event(event: &Value) {
    let class = event["class"].as_str().unwrap_or_default();
    match event["event"].as_str().unwrap_or_default() {
        "reflect" => {
            let state = round_state(round_of(event));
            let attributes = &event["attributes"];
            let cups = |count: u16| json!(count);
            match class {
                SODA => {
                    let name = format!("{:?}", state.flavor);
                    let flavor = json!({ "$enum": { "name": name, "value": state.flavor.value() } });
                    assert_eq!(
                        attributes,
                        &json!({ "NumberCups": cups(state.soda_cups), "Flavor": flavor }),
                        "{event}"
                    );
                }
                WATER => assert_eq!(attributes, &json!({ "NumberCups": cups(state.water_cups) }), "{event}"),
                COFFEE => {
                    assert_eq!(attributes, &json!({ "NumberCups": cups(state.coffee_cups) }), "{event}")
                }
                SERVER => {
                    let level = |name: &str, value: i32| json!({ "name": name, "value": value });
                    let task = format!("{:?}", state.task);
                    let expected = json!({
                        "Name": "Waiter",
                        "PayRate": state.pay_rate,
                        "YearsOfService": 7,
                        "HomeNumber": "555-0100",
                        "HomeAddress": {
                            "Name": "W. Aiter", "Street": "1 Main Street", "City": "Springfield",
                            "State": "IL", "Zip": "62701"
                        },
                        "Efficiency": { "$variant": {
                            "discriminant": level("Senior", 3), "alternative": "Rating", "value": state.rating
                        } },
                        "Cheerfulness": { "$variant": {
                            "discriminant": level("Temporary", 4), "alternative": "TempAgency",
                            "value": "Speedy Staff"
                        } },
                        "State": { "$enum": { "name": task, "value": state.task.value() } },
                    });
                    assert_eq!(attributes, &expected, "{event}");
                }
                other => panic!("a reflect for class {other}: {event}"),
            }
        }
        "interaction" if class == MAIN_COURSE_SERVED => {
            let state = round_state(round_of(event));
            let expected = json!({
                "TemperatureOk": stat(&state.temperature),
                "AccuracyOk": stat(&state.accuracy),
                "TimelinessOk": state.timely,
            });
            assert_eq!(event["parameters"], expected, "{event}");
        }
        "interaction" => assert_eq!(event["parameters"], json!({}), "{event}"),
        _ => {}
    }
}

#[test]
fn the_operator_tool_lists_monitors_sends_and_destroys() {
    let rti = TestRti::start();
    let [tcp, tls, ws, wss] = common::ALL_TRANSPORTS.map(|transport| rti.address(transport));
    let anchor = rti.anchor();

    // An RTI without federation executions; it answers on every transport.
    assert!(run(cli(), &["list", "--rti", &tcp, "--json"]).success().stdout.is_empty());
    for address in [&tcp, &tls, &ws, &wss] {
        let ping =
            run(cli(), &["ping", "--rti", address, "--tls-trust-anchors", &anchor, "--json", "--count", "2"])
                .success();
        let answers = ping.json();
        assert_eq!(answers.len(), 2, "{:?}", ping.stdout);
        for answer in answers {
            assert_eq!(answer["rti"], json!(address));
            let time = |key: &str| answer[key].as_f64().unwrap_or_else(|| panic!("{key} in {answer}"));
            assert!(time("connect_ms") > 0.0 && time("round_trip_ms") > 0.0, "{answer}");
            // The three times are rounded to microseconds independently.
            assert!(time("total_ms") + 0.01 >= time("connect_ms") + time("round_trip_ms"), "{answer}");
        }
    }
    let ping = run(cli(), &["ping", "--rti", &tcp]).success();
    assert!(ping.stdout[0].starts_with(&format!("{tcp}: connected in ")), "{:?}", ping.stdout);

    let waiter = waiter(&tcp, "Restaurant");

    // list and members, as JSON and as text, each over another transport.
    let listed = run(cli(), &["--rti", &ws, "--json", "list"]).success();
    assert_eq!(listed.json(), [json!({ "federation": "Restaurant", "time": "HLAfloat64Time" })]);
    let listed = run(cli(), &["list", "--rti", &tls, "--tls-trust-anchors", &anchor]).success();
    assert_eq!(listed.stdout, ["Restaurant\tHLAfloat64Time"]);
    let members = run(cli(), &["members", "Restaurant", "--rti", &tcp]).success();
    assert_eq!(members.stdout, ["Waiter\twaiter"]);

    // The monitor joins over a secure WebSocket and subscribes to every class of the FOM.
    let mut monitor = Process::spawn(
        cli(),
        &[
            "monitor",
            "Restaurant",
            "--rti",
            &wss,
            "--tls-trust-anchors",
            &anchor,
            "--fom",
            FOM,
            "--json",
            "--name",
            "Watcher",
        ],
    );
    let monitoring =
        json(&monitor.expect_line("the monitor being subscribed", |line| line.contains("\"monitoring\"")));
    assert_eq!(monitoring["federation"], "Restaurant");
    let subscribed = |key: &str| monitoring[key].as_u64().unwrap_or_default();
    assert_eq!((subscribed("object_classes"), subscribed("interaction_classes")), (40, 16), "{monitoring}");
    let members =
        run(cli(), &["members", "Restaurant", "--rti", &wss, "--tls-trust-anchors", &anchor, "--json"])
            .success();
    let expected = [
        json!({ "federation": "Restaurant", "federate": "Waiter", "type": "waiter" }),
        json!({ "federation": "Restaurant", "federate": "Watcher", "type": "microrti-cli" }),
    ];
    assert_eq!(members.json(), expected);

    // Every object instance is discovered at the class it was registered at, every class of
    // interaction arrives as itself, and all values are decoded: watch until each kind was seen.
    let mut discovered: BTreeMap<String, String> = BTreeMap::new();
    let mut reflected: BTreeSet<String> = BTreeSet::new();
    let mut received: BTreeSet<String> = BTreeSet::new();
    let wanted_objects = BTreeSet::from([SODA, WATER, COFFEE, SERVER].map(str::to_owned));
    let wanted_interactions =
        BTreeSet::from([CUSTOMER_SEATED, MAIN_COURSE_SERVED, BY_CASH, CUSTOMER_LEAVES].map(str::to_owned));
    monitor.read_until("every kind of event of the waiter", |line| {
        let event = json(line);
        assert_eq!(event["federate"], "Waiter", "{event}");
        let class = event["class"].as_str().unwrap_or_default().to_owned();
        check_waiter_event(&event);
        match event["event"].as_str() {
            Some("discover") => {
                let object = event["object"].as_str().unwrap_or_default().to_owned();
                assert!(discovered.insert(object, class).is_none(), "discovered twice: {event}");
            }
            Some("reflect") => {
                let known = discovered.get(event["object"].as_str().unwrap_or_default());
                assert_eq!(
                    known,
                    Some(&class),
                    "a reflect before its discover, or at another class: {event}"
                );
                reflected.insert(class);
            }
            Some("interaction") => {
                received.insert(class);
            }
            other => panic!("unexpected event {other:?}: {event}"),
        }
        reflected == wanted_objects && received == wanted_interactions
    });
    assert_eq!(discovered.values().cloned().collect::<BTreeSet<_>>(), wanted_objects);
    assert_eq!(discovered.len(), 4);

    // send: an interaction with a boolean and two records (fields in any order), over TLS.
    let sent = run(
        cli(),
        &[
            "send",
            "Restaurant",
            "CustomerTransactions.FoodServed.MainCourseServed",
            "--rti",
            &tls,
            "--tls-trust-anchors",
            &anchor,
            "--fom",
            FOM,
            "--tag",
            "from the operator",
            "TimelinessOk=true",
            r#"TemperatureOk={"EntreeOk":false,"Veggy1Ok":true,"Veggy2Ok":false}"#,
            r#"AccuracyOk={"Veggy2Ok":true,"EntreeOk":true,"Veggy1Ok":false}"#,
        ],
    )
    .success();
    assert_eq!(sent.stdout, [format!("sent {MAIN_COURSE_SERVED} with 3 parameters")]);
    let seen =
        monitor.read_until("the interaction of the operator", |line| line.contains("from the operator"));
    let event = json(seen.last().expect("a line"));
    let expected = json!({
        "TimelinessOk": true,
        "TemperatureOk": { "EntreeOk": false, "Veggy1Ok": true, "Veggy2Ok": false },
        "AccuracyOk": { "EntreeOk": true, "Veggy1Ok": false, "Veggy2Ok": true },
    });
    assert_eq!(
        (&event["event"], &event["class"]),
        (&json!("interaction"), &json!(MAIN_COURSE_SERVED)),
        "{event}"
    );
    assert_eq!(event["parameters"], expected, "{event}");
    assert_ne!(event["federate"], "Waiter", "{event}");
    // An interaction without parameters needs no FOM.
    let sent =
        run(cli(), &["send", "Restaurant", CUSTOMER_SEATED, "--rti", &ws, "--tag", "walk-in", "--json"])
            .success();
    assert_eq!(sent.json(), [json!({ "sent": CUSTOMER_SEATED, "parameters": 0 })]);
    let seen = monitor.read_until("the second interaction of the operator", |line| line.contains("walk-in"));
    let event = json(seen.last().expect("a line"));
    assert_eq!((&event["class"], &event["parameters"]), (&json!(CUSTOMER_SEATED), &json!({})), "{event}");

    // destroy is refused while federates are joined.
    let refused = run(cli(), &["destroy", "Restaurant", "--rti", &tcp]);
    assert_eq!(refused.code(), Some(1));
    assert!(
        refused.stderr.contains("federation execution Restaurant still has joined federates"),
        "{}",
        refused.stderr
    );
    assert!(refused.stderr.contains("FederatesCurrentlyJoined"), "{}", refused.stderr);

    // The waiter leaves on a signal and deletes its object instances: the monitor reports the removals.
    waiter.terminate();
    let waiter = waiter.finish().success();
    assert!(waiter.has_line(|line| line.starts_with("[Waiter] left after ")), "{:?}", waiter.stdout);
    let mut removed = BTreeMap::new();
    monitor.read_until("the removal of the four object instances", |line| {
        let event = json(line);
        if event["event"] == "remove" {
            let (object, class) = (event["object"].as_str(), event["class"].as_str());
            removed.insert(object.unwrap_or_default().to_owned(), class.unwrap_or_default().to_owned());
        }
        removed.len() == 4
    });
    assert_eq!(removed, discovered);

    // The monitor leaves on a signal; the federation execution is empty and can be destroyed.
    monitor.terminate();
    let monitor = monitor.finish().success();
    assert_eq!(monitor.stderr, "");
    assert!(run(cli(), &["members", "Restaurant", "--rti", &tcp, "--json"]).success().stdout.is_empty());
    let destroyed = run(cli(), &["destroy", "Restaurant", "--rti", &ws]).success();
    assert_eq!(destroyed.stdout, ["federation execution Restaurant destroyed"]);
    assert!(run(cli(), &["list", "--rti", &tcp, "--json"]).success().stdout.is_empty());
    let end = rti.wait_until("every session is closed", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len(), end.sessions_lost), (0, 0, 0), "{end:?}");
}

#[test]
fn the_monitor_selects_classes_and_prints_text() {
    let rti = TestRti::start();
    let tcp = rti.address(TransportKind::Tcp);
    let waiter = waiter(&tcp, "Diner");

    // Subscribed at Food.Drink and CustomerTransactions only: the soda, the water and the coffee are
    // discovered as drinks, the server is not discovered, every interaction arrives as the superclass.
    let monitor = run(
        cli(),
        &[
            "monitor",
            "Diner",
            "--rti",
            &tcp,
            "--fom",
            FOM,
            "--class",
            "Food.Drink",
            "--class",
            CUSTOMER_TRANSACTIONS,
            "--events",
            "14",
        ],
    )
    .success();
    assert_eq!(monitor.stdout[0], "monitoring Diner: 1 object class, 1 interaction class");
    let events = &monitor.stdout[1..];
    assert_eq!(events.len(), 14, "{events:#?}");
    let discovers: Vec<&String> = events.iter().filter(|line| line.starts_with("discover ")).collect();
    assert_eq!(discovers.len(), 3, "{events:#?}");
    for line in events {
        let (kind, rest) = line.split_once(' ').expect("a kind and the rest");
        match kind {
            "discover" => {
                assert!(rest.trim_start().ends_with(&format!("class={DRINK} federate=Waiter")), "{line}")
            }
            "reflect" => {
                let values =
                    rest.split_once(&format!("class={DRINK} federate=Waiter NumberCups=")).expect(line).1;
                assert!(values.parse::<u16>().is_ok(), "only NumberCups, decoded: {line}");
            }
            "interaction" => assert_eq!(rest, format!("{CUSTOMER_TRANSACTIONS} federate=Waiter"), "{line}"),
            other => panic!("unexpected {other}: {line}"),
        }
    }
    assert!(events.iter().any(|line| line.starts_with("reflect ")), "{events:#?}");
    assert!(events.iter().any(|line| line.starts_with("interaction ")), "{events:#?}");

    // A time limit ends the monitor as well; the MOM classes can be asked for.
    let timed =
        run(cli(), &["monitor", "Diner", "--rti", &tcp, "--fom", FOM, "--mom", "--seconds", "0.3", "--json"])
            .success();
    let first = &timed.json()[0];
    // The 40 classes of the FOM module plus the root, HLAmanager and its two subclasses.
    assert_eq!(first["object_classes"], 44, "{first}");
    assert!(first["interaction_classes"].as_u64() > Some(100), "{first}");
    // The counts agree with their nouns.
    let two = ["--class", "Food.Drink", "--class", "Employee.Server", "--events", "1"];
    let counted =
        run(cli(), &[&["monitor", "Diner", "--rti", &tcp, "--fom", FOM][..], &two].concat()).success();
    assert_eq!(counted.stdout[0], "monitoring Diner: 2 object classes, 0 interaction classes");

    waiter.terminate();
    waiter.finish().success();
    run(cli(), &["destroy", "Diner", "--rti", &tcp]).success();
}

#[test]
fn wrong_use_of_the_operator_tool_is_explained_without_a_panic() {
    let rti = TestRti::start();
    let tcp = rti.address(TransportKind::Tcp);
    let served = "CustomerTransactions.FoodServed.MainCourseServed";
    let unreachable = ["--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"];
    let cases: Vec<(Vec<&str>, i32, &str)> = vec![
        (vec![], 2, "Usage: microrti-cli"),
        (vec!["frobnicate"], 2, "unrecognized subcommand 'frobnicate'"),
        (vec!["members"], 2, "<FEDERATION>"),
        (
            [&["list"][..], &unreachable].concat(),
            1,
            "cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
        (
            [&["ping"][..], &unreachable].concat(),
            1,
            "cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
        (vec!["members", "Nowhere", "--rti", &tcp], 1, "federation execution Nowhere does not exist"),
        (
            vec!["destroy", "Nowhere", "--rti", &tcp],
            1,
            "cannot destroy federation execution Nowhere: FederationExecutionDoesNotExist",
        ),
        (
            vec!["monitor", "Nowhere", "--rti", &tcp, "--fom", FOM],
            1,
            "cannot join federation execution Nowhere: FederationExecutionDoesNotExist",
        ),
        // Without --fom the FDD is read once joined: the federation execution is needed first.
        (
            vec!["monitor", "Nowhere", "--rti", &tcp],
            1,
            "cannot join federation execution Nowhere: FederationExecutionDoesNotExist",
        ),
        (
            vec!["monitor", "Nowhere", "--fom", "/nonexistent/fom.xml"],
            1,
            "cannot read the FOM module /nonexistent/fom.xml",
        ),
        (
            vec!["monitor", "Nowhere", "--fom", FOM, "--class", "Pizza"],
            1,
            "no object class and no interaction class named Pizza",
        ),
        (vec!["monitor", "Nowhere", "--fom", FOM, "--seconds=-3"], 1, "`-3` is not a number of seconds"),
        (
            vec!["send", "Nowhere", served, "--rti", &tcp, "TimelinessOk=true"],
            1,
            "cannot join federation execution Nowhere: FederationExecutionDoesNotExist",
        ),
        // The form of the parameters is checked before the RTI is involved, with or without --fom.
        (
            [&["send", "Nowhere", served, "TimelinessOk"][..], &unreachable].concat(),
            1,
            "`TimelinessOk` is not of the form NAME=VALUE",
        ),
        (
            vec!["send", "Nowhere", served, "--fom", FOM, "Tip=3"],
            1,
            "define no parameter Tip for interaction class",
        ),
        (
            vec!["send", "Nowhere", served, "--fom", FOM, "TimelinessOk"],
            1,
            "`TimelinessOk` is not of the form NAME=VALUE",
        ),
        (
            vec!["send", "Nowhere", served, "--fom", FOM, "TimelinessOk=maybe"],
            1,
            "parameter TimelinessOk: `maybe` is not a value of data type HLAboolean",
        ),
        (
            vec!["send", "Nowhere", "Pizza.Delivered", "--fom", FOM, "Slices=8"],
            1,
            "define no interaction class named Pizza.Delivered",
        ),
        (vec!["send", "Nowhere", served, "--rti", &tcp], 1, "cannot join federation execution Nowhere"),
    ];
    for (arguments, code, expected) in cases {
        let refused = run(cli(), &arguments);
        assert_eq!(refused.code(), Some(code), "{arguments:?}: {}", refused.stderr);
        assert!(
            refused.stderr.contains(expected),
            "{arguments:?}: `{expected}` is missing in: {}",
            refused.stderr
        );
        assert!(!refused.stderr.contains("panicked"), "{arguments:?}: {}", refused.stderr);
        assert!(refused.stdout.is_empty(), "{arguments:?}: {:?}", refused.stdout);
    }

    // An interaction class the federation execution does not have: joined, refused, resigned.
    let waiter = waiter(&tcp, "Bistro");
    let unknown = run(cli(), &["send", "Bistro", "Pizza.Delivered", "--rti", &tcp]);
    assert_eq!(unknown.code(), Some(1));
    assert!(unknown.stderr.contains("interaction class Pizza.Delivered: NameNotFound"), "{}", unknown.stderr);
    assert_eq!(run(cli(), &["members", "Bistro", "--rti", &tcp]).success().stdout, ["Waiter\twaiter"]);
    waiter.terminate();
    waiter.finish().success();

    let help = run(cli(), &["--help"]).success().stdout.join("\n");
    for expected in [
        "list",
        "members",
        "destroy",
        "monitor",
        "send",
        "ping",
        "--rti <URL>",
        "--password <PASSWORD>",
        "--tls-trust-anchors <FILE>",
        "--json",
        "FOM MODULES",
        "HLAcurrentFDD",
        "VALUES",
        "NAME=VALUE",
        "$enum",
        "Exit status",
        "Examples:",
    ] {
        assert!(help.contains(expected), "`{expected}` is missing in the help:\n{help}");
    }
    assert!(!help.contains("when the RTI provides the MOM"), "{help}");
    let monitor_help = run(cli(), &["monitor", "--help"]).success().stdout.join("\n");
    for expected in [
        "--fom <FILE>",
        "[default: the current FDD, read from the RTI]",
        "--class <NAME>",
        "--json",
        "--mom",
        "--seconds <SECONDS>",
        "--events <COUNT>",
    ] {
        assert!(monitor_help.contains(expected), "`{expected}` is missing in the help:\n{monitor_help}");
    }
    let send_help = run(cli(), &["send", "--help"]).success().stdout.join("\n");
    assert!(send_help.contains("[default: the current FDD, read from the RTI]"), "{send_help}");
}

/// Without --fom, `monitor` and `send` take the data types from the current FDD the RTI gives out (MOM
/// attribute HLAcurrentFDD of HLAmanager.HLAfederation, 4.1.4.2).
#[test]
fn without_fom_modules_the_tools_read_the_current_fdd_from_the_rti() {
    let rti = TestRti::start();
    let [tcp, ws] = [TransportKind::Tcp, TransportKind::WebSocket].map(|transport| rti.address(transport));
    let waiter = waiter(&tcp, "Brasserie");

    // The whole FDD: the same classes as with the FOM module file, every value decoded.
    let mut monitor =
        Process::spawn(cli(), &["monitor", "Brasserie", "--rti", &ws, "--json", "--name", "Reader"]);
    let monitoring =
        json(&monitor.expect_line("the monitor being subscribed", |line| line.contains("\"monitoring\"")));
    let subscribed = |key: &str| monitoring[key].as_u64().unwrap_or_default();
    assert_eq!((subscribed("object_classes"), subscribed("interaction_classes")), (40, 16), "{monitoring}");
    let mut reflected: BTreeSet<String> = BTreeSet::new();
    let mut received: BTreeSet<String> = BTreeSet::new();
    let wanted_objects = BTreeSet::from([SODA, WATER, COFFEE, SERVER].map(str::to_owned));
    let wanted_interactions =
        BTreeSet::from([CUSTOMER_SEATED, MAIN_COURSE_SERVED, BY_CASH, CUSTOMER_LEAVES].map(str::to_owned));
    monitor.read_until("every kind of event of the waiter, decoded", |line| {
        let event = json(line);
        check_waiter_event(&event);
        let class = event["class"].as_str().unwrap_or_default().to_owned();
        match event["event"].as_str() {
            Some("reflect") => {
                reflected.insert(class);
            }
            Some("interaction") => {
                received.insert(class);
            }
            _ => {}
        }
        reflected == wanted_objects && received == wanted_interactions
    });

    // send encodes with the FDD too; the monitor decodes what was sent.
    let served = "CustomerTransactions.FoodServed.MainCourseServed";
    let sent = run(
        cli(),
        &[
            "send",
            "Brasserie",
            served,
            "--rti",
            &tcp,
            "--tag",
            "encoded with the FDD",
            "TimelinessOk=false",
            r#"TemperatureOk={"EntreeOk":true,"Veggy1Ok":false,"Veggy2Ok":true}"#,
            r#"AccuracyOk={"EntreeOk":false,"Veggy1Ok":false,"Veggy2Ok":true}"#,
        ],
    )
    .success();
    assert_eq!(sent.stdout, [format!("sent {MAIN_COURSE_SERVED} with 3 parameters")]);
    let seen =
        monitor.read_until("the interaction of the operator", |line| line.contains("encoded with the FDD"));
    let event = json(seen.last().expect("a line"));
    let expected = json!({
        "TimelinessOk": false,
        "TemperatureOk": { "EntreeOk": true, "Veggy1Ok": false, "Veggy2Ok": true },
        "AccuracyOk": { "EntreeOk": false, "Veggy1Ok": false, "Veggy2Ok": true },
    });
    assert_eq!((&event["class"], &event["parameters"]), (&json!(MAIN_COURSE_SERVED), &expected), "{event}");

    let one = run(cli(), &["send", "Brasserie", served, "--rti", &tcp, "TimelinessOk=true"]).success();
    assert_eq!(one.stdout, [format!("sent {MAIN_COURSE_SERVED} with 1 parameter")]);

    // What the FDD does not have is refused after joining, and the tool resigns all the same.
    for (arguments, expected) in [
        (
            vec!["send", "Brasserie", served, "--rti", &tcp, "Tip=3"],
            format!(
                "the current FDD of the federation execution defines no parameter Tip for interaction \
                 class {served}"
            ),
        ),
        (
            vec!["send", "Brasserie", served, "--rti", &tcp, "TimelinessOk=maybe"],
            "parameter TimelinessOk: `maybe` is not a value of data type HLAboolean".to_owned(),
        ),
        (
            vec!["send", "Brasserie", "Pizza.Delivered", "--rti", &tcp, "Slices=8"],
            "the current FDD of the federation execution defines no interaction class named Pizza.Delivered"
                .to_owned(),
        ),
        (
            vec!["monitor", "Brasserie", "--rti", &tcp, "--class", "Pizza"],
            "the current FDD of the federation execution defines no object class and no interaction class \
             named Pizza"
                .to_owned(),
        ),
    ] {
        let refused = run(cli(), &arguments);
        assert_eq!(refused.code(), Some(1), "{arguments:?}: {}", refused.stderr);
        let message = refused.stderr.strip_suffix('\n').unwrap_or_default();
        assert!(message.starts_with(&format!("microrti-cli: {expected}")), "{arguments:?}: {message}");
        assert!(!message.contains('\n'), "one line only: {message}");
        assert!(refused.stdout.is_empty(), "{arguments:?}: {:?}", refused.stdout);
    }
    let members = run(cli(), &["members", "Brasserie", "--rti", &tcp]).success();
    assert_eq!(members.stdout, ["Reader\tmicrorti-cli", "Waiter\twaiter"]);

    // Reading the FDD leaves no trace: asked for, the HLAfederation object is discovered like any other.
    let federation = "HLAobjectRoot.HLAmanager.HLAfederation";
    let mom = run(
        cli(),
        &[
            "monitor",
            "Brasserie",
            "--rti",
            &tcp,
            "--json",
            "--mom",
            "--class",
            "HLAmanager.HLAfederation",
            "--events",
            "1",
            "--seconds",
            "20",
        ],
    )
    .success();
    let events = mom.json();
    assert_eq!(events.len(), 2, "{:?}", mom.stdout);
    assert_eq!(
        (&events[1]["event"], &events[1]["class"]),
        (&json!("discover"), &json!(federation)),
        "{:?}",
        events
    );

    monitor.terminate();
    assert_eq!(monitor.finish().success().stderr, "");
    waiter.terminate();
    waiter.finish().success();
    run(cli(), &["destroy", "Brasserie", "--rti", &tcp]).success();
}

/// `tool 2>&1 | head -1`: nobody reads either output any more. The tools end with exit status 1, the
/// failure to write; not with a panic (exit status 101).
#[test]
fn a_tool_whose_output_nobody_reads_ends_without_a_panic() {
    let unreachable = ["list", "--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"];
    for (program, arguments) in [(RESTAURANT, &["demo", "--seconds", "0.2"][..]), (cli(), &unreachable[..])] {
        let mut child = Command::new(program)
            .args(arguments)
            .env_remove("MICRORTI_PASSWORD")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the tool");
        drop(child.stdout.take());
        drop(child.stderr.take());
        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait for the tool") {
                break status;
            }
            assert!(Instant::now() < deadline, "{arguments:?} did not end");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status.code(), Some(1), "{arguments:?}");
    }
}
