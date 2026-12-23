//! Scenario: the Restaurant federation. The demo checks itself on an RTI inside its process and through
//! a server on every transport; a waiter and a guest in two processes show the decoded values.

use crate::common;

#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
use common::RtiProcess;
use common::{Process, RESTAURANT, TempFile, TestRti, WAIT, cli, run};
use microrti::{AdminListen, AdminToken, TransportKind};
#[cfg(unix)]
use microrti_examples::restaurant::{FlavorType, round_state};

/// The number of rounds the demo reports.
fn rounds(stdout: &[String]) -> u64 {
    let line = stdout.iter().find(|line| line.starts_with("demo: the waiter did ")).expect("the summary");
    line["demo: the waiter did ".len()..]
        .split(' ')
        .next()
        .and_then(|count| count.parse().ok())
        .expect("a count")
}

#[test]
fn the_demo_passes_on_the_rti_inside_its_process() {
    let demo = run(RESTAURANT, &["demo", "--seconds", "1", "--period-ms", "20"]).success();
    let done = rounds(&demo.stdout);
    assert!(done >= 5, "{done} rounds in a second at 20 ms: {:#?}", demo.stdout);
    let expected = [
        "demo: 1 s on an RTI inside this process, one round every 20 ms".to_owned(),
        format!(
            "demo: the waiter did {done} rounds: 4 object instances, {} updates, {} interactions",
            4 * done,
            4 * done
        ),
        format!(
            "demo: the guest saw 4 object instances discovered, 4 removed, {} reflects, {} interactions",
            4 * done,
            4 * done
        ),
        "demo: PASS: the guest saw everything the waiter sent, once, with the values sent".to_owned(),
    ];
    for line in &expected {
        assert!(demo.stdout.contains(line), "`{line}` is missing in {:#?}", demo.stdout);
    }
    assert_eq!(demo.stderr, "");
}

#[test]
fn the_demo_passes_through_a_server_on_every_transport() {
    let rti = TestRti::start();
    let anchor = rti.anchor();
    // --rti alone is enough: it implies --external. Every demo opens its two sessions at the server.
    let cases = [
        (TransportKind::Tcp, "evoked", false),
        (TransportKind::Tls, "immediate", true),
        (TransportKind::WebSocket, "immediate", false),
        (TransportKind::WebSocketSecure, "evoked", true),
    ];
    for (transport, model, external) in cases {
        let address = rti.address(transport);
        let federation = format!("Demo-{model}-{}", address.split(':').next().unwrap_or_default());
        let mut arguments = vec!["demo", "--rti", &address, "--tls-trust-anchors", &anchor];
        arguments.extend(["--callback-model", model, "--federation", &federation]);
        arguments.extend(["--seconds", "0.5", "--period-ms", "10"]);
        if external {
            arguments.push("--external");
        }
        let demo = run(RESTAURANT, &arguments).success();
        assert!(rounds(&demo.stdout) >= 3, "{address}: {:#?}", demo.stdout);
        assert!(demo.has_line(|line| line.starts_with("demo: PASS")), "{address}: {:#?}", demo.stdout);
        assert!(demo.has_line(|line| line.contains(&address)), "{address}: {:#?}", demo.stdout);
    }
    // Each demo cleaned up after itself.
    let end = rti.wait_until("every session is closed", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len(), end.sessions_lost), (0, 0, 0), "{end:?}");
    assert_eq!(end.sessions_opened, 8, "two federates per demo");
}

// The guest is ended by a signal: Windows has none to send to another process.
#[cfg(unix)]
#[test]
fn a_waiter_and_a_guest_in_two_processes_show_decoded_values() {
    let rti = TestRti::start();
    let (tcp, ws) = (rti.address(TransportKind::Tcp), rti.address(TransportKind::WebSocket));

    let mut guest =
        Process::spawn(RESTAURANT, &["guest", "--rti", &ws, "--verbose", "--callback-model", "immediate"]);
    guest.expect_line("the guest subscribing", |line| {
        line == "[Guest] joined federation execution Restaurant and subscribed"
    });

    const ROUNDS: u64 = 6;
    let waiter =
        run(RESTAURANT, &["waiter", "--rti", &tcp, "--rounds", "6", "--period-ms", "10", "--verbose"])
            .success();
    let last = round_state(ROUNDS);
    let expected = [
        "[Waiter] joined federation execution Restaurant".to_owned(),
        "[Waiter] ready: 4 object instances registered".to_owned(),
        format!("[Waiter] round 6: {} cups of {:?} soda, {:?}", last.soda_cups, last.flavor, last.task),
        "[Waiter] left after 6 rounds: 24 updates and 24 interactions sent".to_owned(),
    ];
    for line in &expected {
        assert!(waiter.stdout.contains(line), "`{line}` is missing in {:#?}", waiter.stdout);
    }
    // One round, in a federation execution of its own.
    let single = ["waiter", "--rti", &tcp, "--federation", "Single", "--rounds", "1", "--period-ms", "10"];
    let single = run(RESTAURANT, &single).success();
    let left =
        "[Waiter] left after 1 round: 4 updates and 4 interactions sent; federation execution destroyed";
    assert_eq!(single.stdout.last().map(String::as_str), Some(left), "{:#?}", single.stdout);

    // The guest has seen the waiter leave when the fourth object instance is removed.
    let mut removed = 0;
    guest.read_until("the removal of the four object instances", |line| {
        removed += usize::from(line.starts_with("[Guest] remove "));
        removed == 4
    });
    guest.terminate();
    let guest = guest.finish().success();
    let text = guest.stdout.join("\n");
    assert_eq!(last.flavor, FlavorType::RootBeer);
    for expected in [
        // Discovered at the subscribed class: the soda as itself, water and coffee as drinks.
        "discover    HLAobject-1 class=HLAobjectRoot.Food.Drink.Soda federate=Waiter",
        "discover    HLAobject-2 class=HLAobjectRoot.Food.Drink federate=Waiter",
        "discover    HLAobject-3 class=HLAobjectRoot.Food.Drink federate=Waiter",
        "discover    HLAobject-4 class=HLAobjectRoot.Employee.Server federate=Waiter",
        // Every data type of the FOM that the waiter uses, decoded.
        "reflect     HLAobject-1 class=HLAobjectRoot.Food.Drink.Soda federate=Waiter NumberCups=6 \
         Flavor=RootBeer(103)",
        "reflect     HLAobject-2 class=HLAobjectRoot.Food.Drink federate=Waiter NumberCups=12",
        "reflect     HLAobject-3 class=HLAobjectRoot.Food.Drink federate=Waiter NumberCups=18",
        "Name=\"Waiter\" PayRate=14.0 YearsOfService=7 HomeNumber=\"555-0100\"",
        "HomeAddress={Name: \"W. Aiter\", Street: \"1 Main Street\", City: \"Springfield\", \
         State: \"IL\", Zip: \"62701\"}",
        "Efficiency=Senior(3){Rating: 6} Cheerfulness=Temporary(4){TempAgency: \"Speedy Staff\"} \
         State=Serving(2)",
        // Received at the subscribed class: the main course with its parameters, the rest promoted.
        "interaction HLAinteractionRoot.CustomerTransactions.FoodServed.MainCourseServed federate=Waiter \
         TemperatureOk={EntreeOk: true, Veggy1Ok: true, Veggy2Ok: true} \
         AccuracyOk={EntreeOk: true, Veggy1Ok: true, Veggy2Ok: false} TimelinessOk=false",
        "interaction HLAinteractionRoot.CustomerTransactions federate=Waiter\n",
        "remove      HLAobject-4 class=HLAobjectRoot.Employee.Server federate=Waiter",
        "[Guest] left: 4 object instances discovered, 4 removed, 24 reflects, 24 interactions",
    ] {
        assert!(text.contains(expected), "`{expected}` is missing in:\n{text}");
    }
    assert!(!text.contains("0x"), "a value was not decoded:\n{text}");
    let end = rti.wait_until("the guest destroyed the federation execution", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len()), (0, 0), "{end:?}");
}

#[test]
fn a_waiter_resigned_by_the_rti_says_why_and_disconnects() {
    // The RTI tells a federate it resigned on its behalf with Federate Resigned (4.13): here the
    // administrator does it, through the administration API.
    let token = "the-admin-of-the-restaurant";
    let rti = TestRti::with(|settings| {
        settings.admin.listen = Some(AdminListen::loopback());
        settings.admin.admin_token = Some(AdminToken::new(token).expect("a token"));
    });
    let (tcp, admin) = (rti.address(TransportKind::Tcp), rti.admin_endpoint());
    let token_file = TempFile::new("admin.token", token);
    let token_file = token_file.text();
    let told = "restaurant: the RTI resigned this federate from its federation execution (Federate Resigned, \
                4.13): resigned by the administrator of the RTI";
    for (model, federation) in [("evoked", "Evoked"), ("immediate", "Immediate")] {
        let mut guest = Process::spawn(
            RESTAURANT,
            &["guest", "--rti", &tcp, "--federation", federation, "--callback-model", model, "--verbose"],
        );
        guest.expect_line("the guest subscribing", |line| line.ends_with("and subscribed"));
        let mut waiter = Process::spawn(
            RESTAURANT,
            &[
                "waiter",
                "--rti",
                &tcp,
                "--federation",
                federation,
                "--callback-model",
                model,
                "--period-ms",
                "20",
                "--verbose",
            ],
        );
        waiter.expect_line("a first round", |line| line.starts_with("[Waiter] round 1:"));
        let resign = [
            "--rti",
            &admin,
            "--token-file",
            &token_file,
            "federate",
            "resign",
            federation,
            "Waiter",
            "--by-name",
            "--resign-action",
            "delete_objects",
            "--yes",
        ];
        run(cli(), &resign).success();
        assert!(waiter.exits_within(WAIT), "the waiter goes on after it was resigned ({model})");
        let waiter = waiter.finish();
        assert_eq!(waiter.code(), Some(1), "{model}: {}", waiter.stderr);
        assert_eq!(waiter.stderr.trim(), told, "{model}");
        assert!(!waiter.has_line(|line| line.starts_with("[Waiter] left")), "it did not resign itself");

        // The guest, which only takes callbacks, too.
        let resign_guest: Vec<&str> =
            resign.iter().map(|argument| if *argument == "Waiter" { "Guest" } else { argument }).collect();
        run(cli(), &resign_guest).success();
        assert!(guest.exits_within(WAIT), "the guest goes on after it was resigned ({model})");
        let guest = guest.finish();
        assert_eq!((guest.code(), guest.stderr.trim()), (Some(1), told), "{model}");
        assert!(!guest.has_line(|line| line.starts_with("[Guest] left")), "it did not resign itself");

        // Both disconnected (4.3): their sessions ended, and none was lost.
        let end = rti.wait_until("the federates disconnected", |status| status.sessions == 0);
        assert_eq!((end.sessions_lost, end.federates), (0, 0), "{model}: {end:?}");
    }
}

// The guest is ended by a signal: Windows has none to send to another process.
#[cfg(unix)]
#[test]
fn the_objects_of_a_killed_waiter_are_removed_for_the_guest() {
    // The Restaurant FOM names no automatic resign action; the waiter sets its directive itself (10.45),
    // so that the RTI deletes its object instances when its session is purged, here after one second.
    let rti = TestRti::with(|settings| settings.rti_timeout_purge = Duration::from_secs(1));
    let (tcp, tls) = (rti.address(TransportKind::Tcp), rti.address(TransportKind::Tls));
    let anchor = rti.anchor();
    let common = ["--federation", "Crash", "--rti"];
    let mut guest = Process::spawn(
        RESTAURANT,
        &[&["guest", "--verbose"][..], &common, &[&tls, "--tls-trust-anchors", &anchor]].concat(),
    );
    guest.expect_line("the guest subscribing", |line| line.ends_with("and subscribed"));
    let mut waiter =
        Process::spawn(RESTAURANT, &[&["waiter", "--period-ms", "20"][..], &common, &[&tcp]].concat());
    guest.expect_line("a first reflect", |line| line.starts_with("[Guest] reflect "));

    waiter.kill();
    let mut removed = 0;
    guest.read_until("the removal of the four object instances", |line| {
        removed += usize::from(line.starts_with("[Guest] remove "));
        removed == 4
    });
    let lost = rti.wait_until("the session of the waiter is purged", |status| status.sessions_lost == 1);
    assert_eq!((lost.federates, lost.sessions), (1, 1), "{lost:?}");

    guest.terminate();
    let guest = guest.finish().success();
    let summary = guest.stdout.last().expect("a summary");
    assert!(summary.starts_with("[Guest] left: 4 object instances discovered, 4 removed, "), "{summary}");
    let end = rti.wait_until("the guest destroyed the federation execution", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len()), (0, 0), "{end:?}");
}

// Signals: Windows has none to send to another process.
#[cfg(unix)]
#[test]
fn a_second_signal_ends_a_demo_whose_rti_is_gone() {
    // The demo has no time limit for leaving: after a first signal it waits for an RTI that has vanished
    // (its sessions wait to be resumed, FED_TIMEOUT_RECONNECT). A second signal ends it.
    let mut rti = RtiProcess::start(&["--listen", "tcp://127.0.0.1:0", "--log-level", "warn"]);
    let tcp = rti.address("tcp");
    let arguments =
        ["demo", "--external", "--rti", &tcp, "--seconds", "600", "--period-ms", "20", "--verbose"];
    let mut demo = Process::spawn(RESTAURANT, &arguments);
    demo.expect_line("the guest receiving", |line| line.starts_with("[Guest] reflect "));
    rti.process.kill();
    // Two signals sent close together may arrive as one: they are sent until the demo ends.
    let deadline = Instant::now() + WAIT;
    while !demo.exits_within(Duration::from_millis(200)) {
        assert!(Instant::now() < deadline, "the demo did not end on repeated signals");
        demo.terminate();
    }
    let demo = demo.finish();
    assert_eq!(demo.code(), Some(1), "{}", demo.stderr);
    assert_eq!(demo.stderr, "restaurant: second signal: quitting without waiting for the RTI\n");
    assert!(!demo.has_line(|line| line.starts_with("demo: PASS")), "{:#?}", demo.stdout);
}

#[test]
fn wrong_use_of_restaurant_is_explained_without_a_panic() {
    let cases: [(&[&str], i32, &str); 8] = [
        (&[], 2, "Usage: restaurant"),
        (&["cook"], 2, "unrecognized subcommand 'cook'"),
        (&["waiter", "--period-ms", "0"], 2, "0 is not in 1.."),
        (&["demo", "--seconds=-1"], 1, "restaurant: `-1` is not a number of seconds"),
        (
            &["waiter", "--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"],
            1,
            "restaurant: cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
        (
            &["demo", "--external", "--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"],
            1,
            "restaurant: cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
        // --rti implies --external, before or after the subcommand: the demo goes to that RTI.
        (
            &["demo", "--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"],
            1,
            "restaurant: cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
        (
            &["--rti", "tcp://127.0.0.1:1", "demo", "--setting", "FED_TIMEOUT_CONNECT=2"],
            1,
            "restaurant: cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed",
        ),
    ];
    for (arguments, code, expected) in cases {
        let refused = run(RESTAURANT, arguments);
        assert_eq!(refused.code(), Some(code), "{arguments:?}: {}", refused.stderr);
        assert!(refused.stderr.contains(expected), "{arguments:?}: {}", refused.stderr);
        assert!(!refused.stderr.contains("panicked"), "{arguments:?}: {}", refused.stderr);
    }
    let help = run(RESTAURANT, &["--help"]).success().stdout.join("\n");
    for expected in ["waiter", "guest", "demo", "--rti <URL>", "--federation <NAME>", "Examples:"] {
        assert!(help.contains(expected), "`{expected}` is missing in the help:\n{help}");
    }
    let demo_help = run(RESTAURANT, &["demo", "--help"]).success().stdout.join("\n");
    for expected in ["--seconds <SECONDS>", "--external", "implied by --rti", "--period-ms <MILLISECONDS>"] {
        assert!(demo_help.contains(expected), "`{expected}` is missing in the help:\n{demo_help}");
    }
}
