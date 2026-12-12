//! Scenario: the operator tool `microrti-cli` against a real RTI. The tool is a client of the
//! administration API of the server (its commands are tested in the crate `microrti-cli`, against a
//! stand-in of the API); here, `ping --fedpro` checks the Federate Protocol listeners over all four
//! transports without joining, and a tool whose output nobody reads ends without a panic.

use crate::common;

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::{ALL_TRANSPORTS, RESTAURANT, TestRti, WAIT, cli, run};
use serde_json::json;

#[test]
fn ping_fedpro_answers_on_every_transport_without_joining() {
    let rti = TestRti::start();
    let anchor = rti.anchor();
    for transport in ALL_TRANSPORTS {
        let address = rti.address(transport);
        let ping = run(
            cli(),
            &["ping", "--fedpro", &address, "--tls-trust-anchors", &anchor, "--json", "--count", "2"],
        )
        .success();
        let answers = ping.json();
        assert_eq!(answers.len(), 2, "{:?}", ping.stdout);
        for answer in answers {
            assert_eq!(answer["fedpro"], json!(address));
            let time = |key: &str| answer[key].as_f64().unwrap_or_else(|| panic!("{key} in {answer}"));
            assert!(time("connect_ms") > 0.0 && time("disconnect_ms") >= 0.0, "{answer}");
            // The three times are rounded to microseconds independently.
            assert!(time("total_ms") + 0.01 >= time("connect_ms") + time("disconnect_ms"), "{answer}");
        }
    }
    let tcp = rti.address(common::ALL_TRANSPORTS[0]);
    let ping = run(cli(), &["ping", "--fedpro", &tcp]).success();
    assert!(ping.stdout[0].starts_with(&format!("{tcp}: connected in ")), "{:?}", ping.stdout);
    // Eight sessions and one more, all gone, and nobody ever joined.
    let idle = rti.wait_until("the sessions of the pings are gone", |status| status.sessions == 0);
    assert_eq!((idle.sessions_opened, idle.federates, idle.federations.len()), (9, 0, 0), "{idle:?}");
}

/// `tool 2>&1 | head -0`: nobody reads either output any more. The tools end with their exit status (1 for
/// the failure of the example to write, 5 for an RTI the operator tool cannot reach); not with a panic
/// (exit status 101).
#[test]
fn a_tool_whose_output_nobody_reads_ends_without_a_panic() {
    let unreachable = ["ping", "--fedpro", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"];
    for (program, arguments, code) in
        [(RESTAURANT, &["demo", "--seconds", "0.2"][..], 1), (cli(), &unreachable[..], 5)]
    {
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
        assert_eq!(status.code(), Some(code), "{arguments:?}");
    }
}
