//! Scenario: `chat` processes talk to each other through a real RTI, over every transport, and the room
//! notices who comes, who leaves and who vanishes.

use crate::common;

#[cfg(unix)]
use std::time::Duration;
use std::time::Instant;

use common::{
    CHAT, Process, RtiProcess, TestCertificate, TestRti, WAIT, federation_executions, federation_members, run,
};
use microrti::{RtiConfig, TransportKind};
#[cfg(unix)]
use microrti_examples::session::LEAVE_GRACE;

/// Starts a chat participant and waits until it is in the room and listening.
fn enter(arguments: &[&str], name: &str, room: &str) -> Process {
    let mut all = vec!["--name", name, "--federation", room];
    all.extend_from_slice(arguments);
    let mut participant = Process::spawn(CHAT, &all);
    let greeting = format!("* {name} joined {room} at ");
    participant.expect_line("its own arrival", |line| line.starts_with(&greeting));
    participant
}

#[test]
fn two_chat_processes_talk_through_the_real_microrti_binary() {
    let certificate = TestCertificate::generate();
    let (chain, key) = (certificate.certificate.text(), certificate.key.text());
    let rti = RtiProcess::start(&[
        "--listen",
        "tcp://127.0.0.1:0",
        "--listen",
        "tls://127.0.0.1:0",
        "--tls-cert",
        &chain,
        "--tls-key",
        &key,
        "--log-level",
        "warn",
    ]);
    let (tcp, tls) = (rti.address("tcp"), rti.address("tls"));

    // Alice over TCP with immediate callbacks, Bob over TLS (validating the RTI certificate) with evoked
    // callbacks.
    let mut alice = enter(&["--rti", &tcp], "alice", "Lobby");
    let mut bob =
        enter(&["--rti", &tls, "--tls-trust-anchors", &chain, "--callback-model", "evoked"], "bob", "Lobby");
    bob.expect_line("bob discovers alice", |line| line == "* alice joined");
    alice.expect_line("alice discovers bob", |line| line == "* bob joined");

    alice.say("hello bob");
    bob.expect_line("what alice said", |line| line == "<alice> hello bob");
    bob.say("hi alice, how are you?");
    alice.expect_line("what bob said", |line| line == "<bob> hi alice, how are you?");
    alice.say("très bien ☕ = 1 + 1");
    bob.expect_line("a line beyond ASCII", |line| line == "<alice> très bien ☕ = 1 + 1");
    for number in 0..50 {
        bob.say(&format!("line {number}"));
    }
    for number in 0..50 {
        let expected = format!("<bob> line {number}");
        assert_eq!(
            alice.expect_line("the next line of bob", |line| line.starts_with("<bob> line")),
            expected
        );
    }

    // The RTI reports the room and its two participants.
    assert_eq!(federation_executions(&tcp), ["Lobby\tHLAfloat64Time"]);
    assert_eq!(federation_members(&tcp, "Lobby"), ["alice\tchat", "bob\tchat"]);

    // Bob leaves at the end of his input; Alice is told and stays.
    bob.close_input();
    alice.expect_line("bob leaving", |line| line == "* bob left");
    let bob = bob.finish().success();
    assert_eq!(bob.stdout.last().map(String::as_str), Some("* left Lobby"), "{:?}", bob.stdout);

    // Alice leaves on a signal, as with Ctrl-C (at the end of her input on Windows, which has no signal); she is the last one and closes the room.
    #[cfg(unix)]
    alice.terminate();
    #[cfg(not(unix))]
    alice.close_input();
    let alice = alice.finish().success();
    assert_eq!(alice.stdout.last().map(String::as_str), Some("* left Lobby; the room is closed"));
    assert_eq!(alice.stderr, "");
    let listed = federation_executions(&tcp);
    assert!(listed.is_empty(), "{listed:?}");

    rti.stop();
}

#[test]
fn chat_over_websockets_with_a_password() {
    let rti = TestRti::with(|settings| settings.engine = RtiConfig::with_password("sesame"));
    let (ws, wss) = (rti.address(TransportKind::WebSocket), rti.address(TransportKind::WebSocketSecure));
    let anchor = rti.anchor();

    let mut carol =
        enter(&["--rti", &ws, "--password", "sesame", "--callback-model", "evoked"], "carol", "Vault");
    let mut dave =
        enter(&["--rti", &wss, "--tls-trust-anchors", &anchor, "--password", "sesame"], "dave", "Vault");
    dave.expect_line("dave discovers carol", |line| line == "* carol joined");
    carol.expect_line("carol discovers dave", |line| line == "* dave joined");
    carol.say("the password works");
    dave.expect_line("what carol said", |line| line == "<carol> the password works");
    dave.say("over a secure WebSocket too");
    carol.expect_line("what dave said", |line| line == "<dave> over a secure WebSocket too");

    // Without the password, or with a wrong one, nobody gets in: a message and exit status 1.
    for arguments in [vec!["--rti", ws.as_str()], vec!["--rti", ws.as_str(), "--password", "guess"]] {
        let refused = run(CHAT, &[arguments, vec!["--name", "mallory", "--federation", "Vault"]].concat());
        assert_eq!(refused.code(), Some(1), "{}", refused.stderr);
        assert!(refused.stderr.starts_with("chat: cannot connect to the RTI at ws://"), "{}", refused.stderr);
        assert!(!refused.stderr.contains("panicked") && refused.stdout.is_empty(), "{}", refused.stderr);
    }
    // A name that is taken is refused with the name of the exception.
    let twin = run(CHAT, &["--rti", &ws, "--password", "sesame", "--name", "carol", "--federation", "Vault"]);
    assert_eq!(twin.code(), Some(1), "{}", twin.stderr);
    assert!(twin.stderr.contains("cannot join federation execution Vault as carol"), "{}", twin.stderr);
    assert!(twin.stderr.contains("FederateNameAlreadyInUse"), "{}", twin.stderr);

    carol.close_input();
    dave.expect_line("carol leaving", |line| line == "* carol left");
    carol.finish().success();
    let dave = dave.finish().success();
    assert_eq!(dave.stdout.last().map(String::as_str), Some("* left Vault; the room is closed"));
    let end = rti.wait_until("everybody is gone", |status| status.sessions == 0);
    assert_eq!((end.federates, end.federations.len(), end.sessions_lost), (0, 0, 0), "{end:?}");
}

#[test]
fn a_chat_federate_killed_with_sigkill_is_removed_for_the_others() {
    // A session without connection is purged after one second; its federate is then lost (4.1.6) and
    // the automatic resign action of the chat FOM deletes its participant object.
    let rti = RtiProcess::start(&[
        "--listen",
        "tcp://127.0.0.1:0",
        "--rti-timeout-purge",
        "1",
        "--log-level",
        "warn",
    ]);
    let tcp = rti.address("tcp");
    let mut alice = enter(&["--rti", &tcp], "alice", "Cliff");
    let mut bob = enter(&["--rti", &tcp], "bob", "Cliff");
    bob.expect_line("bob discovers alice", |line| line == "* alice joined");
    alice.expect_line("alice discovers bob", |line| line == "* bob joined");
    bob.say("famous last words");
    alice.expect_line("what bob said", |line| line == "<bob> famous last words");

    let killed = Instant::now();
    bob.kill();
    alice.expect_line("the RTI removing the object of the lost federate", |line| line == "* bob left");
    let noticed = killed.elapsed();
    assert!(noticed < WAIT, "{noticed:?}");
    println!("the RTI removed the killed federate's object after {noticed:?}");
    assert_eq!(federation_members(&tcp, "Cliff"), ["alice\tchat"]);

    // The RTI is healthy: the name is free again and the newcomer is heard.
    let mut bob = enter(&["--rti", &tcp], "bob", "Cliff");
    bob.expect_line("the new bob discovers alice", |line| line == "* alice joined");
    alice.expect_line("alice discovers the new bob", |line| line == "* bob joined");
    bob.say("back again");
    alice.expect_line("what the new bob said", |line| line == "<bob> back again");

    bob.close_input();
    bob.finish().success();
    alice.close_input();
    let alice = alice.finish().success();
    assert_eq!(alice.stdout.last().map(String::as_str), Some("* left Cliff; the room is closed"));
    rti.stop();
}

// Signals: Windows has none to send to another process.
#[cfg(unix)]
#[test]
fn chat_quits_on_a_signal_when_the_rti_is_gone() {
    // The RTI vanishes without a word: the sessions of the participants wait to be resumed, and every
    // service they invoke, Delete Object Instance and Resign first, waits with them (FED_TIMEOUT_RECONNECT,
    // ten minutes). A signal must end the participant all the same, without the RTI.
    let mut rti = RtiProcess::start(&["--listen", "tcp://127.0.0.1:0", "--log-level", "warn"]);
    let tcp = rti.address("tcp");
    let immediate = enter(&["--rti", &tcp], "alice", "Gone");
    let evoked = enter(&["--rti", &tcp, "--callback-model", "evoked"], "bob", "Gone");
    rti.process.kill();
    for participant in [immediate, evoked] {
        let signalled = Instant::now();
        participant.terminate();
        // `finish` fails the test when the process is still there after WAIT.
        let gone = participant.finish();
        let took = signalled.elapsed();
        println!("a participant quit {took:?} after the signal");
        assert_eq!(gone.code(), Some(1), "{}", gone.stderr);
        assert_eq!(
            gone.stderr,
            "chat: the RTI could not be reached for 2 s after the signal: quitting without waiting for the \
             RTI\n"
        );
        assert!(took >= LEAVE_GRACE, "{took:?}: the grace is given to leaving in order first");
        assert!(!gone.has_line(|line| line.starts_with("* left")), "{:?}", gone.stdout);
    }
}

// Signals: Windows has none to send to another process.
#[cfg(unix)]
#[test]
fn chat_leaves_in_order_after_a_signal_when_the_rti_answers_late() {
    // The RTI is there but slow (stopped here for longer than LEAVE_GRACE): the connections stay up and
    // the sessions are not being resumed. A signal must not cut the participants off: they wait for the
    // answers, resign and close the room as usual.
    let rti = RtiProcess::start(&["--listen", "tcp://127.0.0.1:0", "--log-level", "warn"]);
    let tcp = rti.address("tcp");
    let mut immediate = enter(&["--rti", &tcp], "alice", "Slow");
    let mut evoked = enter(&["--rti", &tcp, "--callback-model", "evoked"], "bob", "Slow");
    immediate.expect_line("alice discovers bob", |line| line == "* bob joined");
    rti.process.pause();
    immediate.terminate();
    evoked.terminate();
    let waited = LEAVE_GRACE + Duration::from_secs(1);
    assert!(
        !immediate.exits_within(waited),
        "alice quit while the RTI was only slow: {}",
        immediate.stderr()
    );
    assert!(
        !evoked.exits_within(Duration::ZERO),
        "bob quit while the RTI was only slow: {}",
        evoked.stderr()
    );
    rti.process.resume();
    for participant in [immediate, evoked] {
        let left = participant.finish().success();
        assert!(left.has_line(|line| line.starts_with("* left Slow")), "{:?}", left.stdout);
        assert_eq!(left.stderr, "");
    }
    let listed = federation_executions(&tcp);
    assert!(listed.is_empty(), "the last one closed the room: {listed:?}");
    rti.stop();
}

#[test]
fn wrong_use_of_chat_is_explained_without_a_panic() {
    // Nothing listens on port 1.
    let unreachable = run(CHAT, &["--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"]);
    assert_eq!(unreachable.code(), Some(1));
    assert!(
        unreachable
            .stderr
            .starts_with("chat: cannot connect to the RTI at tcp://127.0.0.1:1: ConnectionFailed"),
        "{}",
        unreachable.stderr
    );
    let cases: [(&[&str], &str); 4] = [
        (&["--callback-model", "sometimes"], "invalid value 'sometimes'"),
        (&["--rti"], "a value is required"),
        (&["--rti", "carrier-pigeon://coop"], "cannot connect to the RTI at carrier-pigeon://coop"),
        (&["--setting", "FED_TIMEOUT_CONNECT=soon"], "FED_TIMEOUT_CONNECT"),
    ];
    for (arguments, expected) in cases {
        let refused = run(CHAT, arguments);
        assert!(matches!(refused.code(), Some(1 | 2)), "{arguments:?}: {:?}", refused.status);
        assert!(refused.stderr.contains(expected), "{arguments:?}: {}", refused.stderr);
        assert!(!refused.stderr.contains("panicked"), "{arguments:?}: {}", refused.stderr);
    }
    let help = run(CHAT, &["--help"]).success();
    let text = help.stdout.join("\n");
    for expected in [
        "--rti <URL>",
        "tcp://localhost:15164",
        "--federation <NAME>",
        "--name <NAME>",
        "--password <PASSWORD>",
        "HLAplainTextPassword",
        "--callback-model <MODEL>",
        "evoked",
        "immediate",
        "--tls-trust-anchors <FILE>",
        "on a second Ctrl-C",
        "Examples:",
    ] {
        assert!(text.contains(expected), "`{expected}` is missing in the help:\n{text}");
    }
}
