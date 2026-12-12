//! A password for an RTI that does not require authorization: refused (IEEE 1516.1-2025, 12.5), and the
//! tools say where the password came from, whether `--password` or `MICRORTI_PASSWORD`. The operator tool
//! sends a password with `ping --fedpro` only, and says no with exit status 4; `chat` with 1.

use crate::common;

use std::process::Command;

use common::{CHAT, TestRti, cli, run};
use microrti::{RtiConfig, TransportKind};

/// Runs a tool with `MICRORTI_PASSWORD` set, as a shell that still exports it would.
fn run_with_password_variable(program: &str, arguments: &[&str], password: &str) -> (Option<i32>, String) {
    let output = Command::new(program)
        .args(arguments)
        .env("MICRORTI_PASSWORD", password)
        .env_remove("MICRORTI_CONFIG")
        .env_remove("RUST_LOG")
        .output()
        .unwrap_or_else(|error| panic!("cannot run {program}: {error}"));
    (output.status.code(), String::from_utf8_lossy(&output.stderr).into_owned())
}

/// Exit status of a refused Connect: 4 for the operator tool (refused), 1 for `chat`.
const TOOL_REFUSED: i32 = 4;
const CHAT_REFUSED: i32 = 1;

/// The refusal of a password by an RTI without authorization (12.5), with the hint for that case.
#[track_caller]
fn assert_explained(code: Option<i32>, expected: i32, stderr: &str, address: &str) {
    assert_refused(code, expected, stderr, address);
    let hint = "hint: the password comes from --password or from the environment variable MICRORTI_PASSWORD; \
                this RTI does not require authorization and refuses every password (IEEE 1516.1-2025, 12.5), so \
                leave both out";
    assert!(stderr.contains(hint), "{stderr}");
}

#[track_caller]
fn assert_refused(code: Option<i32>, expected: i32, stderr: &str, address: &str) {
    assert_eq!(code, Some(expected), "{stderr}");
    assert!(stderr.contains(&format!("cannot connect to the RTI at {address}: Unauthorized: ")), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn a_password_for_an_rti_without_authorization_is_refused_and_explained() {
    let rti = TestRti::start();
    let tcp = rti.address(TransportKind::Tcp);

    let refused = run(cli(), &["ping", "--fedpro", &tcp, "--password", "left over"]);
    assert_explained(refused.code(), TOOL_REFUSED, &refused.stderr, &tcp);
    assert!(refused.stderr.contains("not configured for authorization"), "{}", refused.stderr);
    let (code, stderr) = run_with_password_variable(cli(), &["ping", "--fedpro", &tcp], "left over");
    assert_explained(code, TOOL_REFUSED, &stderr, &tcp);
    let (code, stderr) = run_with_password_variable(CHAT, &["--rti", &tcp, "--name", "eve"], "left over");
    assert_explained(code, CHAT_REFUSED, &stderr, &tcp);

    // Without a password the same RTI serves the tool.
    run(cli(), &["ping", "--fedpro", &tcp]).success();
    let idle = rti.wait_until("the refused sessions are gone", |status| status.sessions == 0);
    assert_eq!((idle.connected, idle.federates), (0, 0));
}

#[test]
fn an_rti_with_authorization_takes_the_password_of_the_variable() {
    let rti = TestRti::with(|settings| settings.engine = RtiConfig::with_password("sesame"));
    let tcp = rti.address(TransportKind::Tcp);
    let (code, stderr) = run_with_password_variable(cli(), &["ping", "--fedpro", &tcp], "sesame");
    assert_eq!(code, Some(0), "{stderr}");
    // A wrong password: the hint says where it came from, not that the RTI refuses every password.
    let (code, stderr) = run_with_password_variable(cli(), &["ping", "--fedpro", &tcp], "guess");
    assert_refused(code, TOOL_REFUSED, &stderr, &tcp);
    let hint = "hint: the password comes from --password or from the environment variable MICRORTI_PASSWORD; \
                this RTI requires authorization and does not accept that password";
    assert!(stderr.contains(hint), "{stderr}");
    assert!(!stderr.contains("12.5") && !stderr.contains("leave both out"), "{stderr}");
    // Without one there is no password to explain; the tool says one is needed.
    let refused = run(cli(), &["ping", "--fedpro", &tcp]);
    assert_eq!(refused.code(), Some(TOOL_REFUSED), "{}", refused.stderr);
    assert!(refused.stderr.contains("Unauthorized"), "{}", refused.stderr);
    assert!(!refused.stderr.contains("the password comes from"), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("hint: this RTI requires authorization: give --password"),
        "{}",
        refused.stderr
    );
}
