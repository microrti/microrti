//! A password for an RTI that does not require authorization: refused (IEEE 1516.1-2025, 12.5), and the
//! tools say where the password came from, whether `--password` or `MICRORTI_PASSWORD`.

mod common;

use std::process::Command;

use common::{CHAT, CLI, TestRti, run};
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

#[track_caller]
fn assert_explained(code: Option<i32>, stderr: &str, address: &str) {
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains(&format!("cannot connect to the RTI at {address}: Unauthorized: ")), "{stderr}");
    assert!(stderr.contains("MICRORTI_PASSWORD") && stderr.contains("12.5"), "{stderr}");
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn a_password_for_an_rti_without_authorization_is_refused_and_explained() {
    let rti = TestRti::start();
    let tcp = rti.address(TransportKind::Tcp);

    let refused = run(CLI, &["list", "--rti", &tcp, "--password", "left over"]);
    assert_explained(refused.code(), &refused.stderr, &tcp);
    assert!(refused.stderr.contains("not configured for authorization"), "{}", refused.stderr);
    let (code, stderr) = run_with_password_variable(CLI, &["ping", "--rti", &tcp], "left over");
    assert_explained(code, &stderr, &tcp);
    let (code, stderr) = run_with_password_variable(CHAT, &["--rti", &tcp, "--name", "eve"], "left over");
    assert_explained(code, &stderr, &tcp);

    // Without a password the same RTI serves the tool.
    run(CLI, &["list", "--rti", &tcp]).success();
    let idle = rti.wait_until("the refused sessions are gone", |status| status.sessions == 0);
    assert_eq!((idle.connected, idle.federates), (0, 0));
}

#[test]
fn an_rti_with_authorization_takes_the_password_of_the_variable() {
    let rti = TestRti::with(|settings| settings.engine = RtiConfig::with_password("sesame"));
    let tcp = rti.address(TransportKind::Tcp);
    let (code, stderr) = run_with_password_variable(CLI, &["list", "--rti", &tcp], "sesame");
    assert_eq!(code, Some(0), "{stderr}");
    // A wrong password gets the same explanation; without one there is nothing to explain.
    let (code, stderr) = run_with_password_variable(CLI, &["list", "--rti", &tcp], "guess");
    assert_explained(code, &stderr, &tcp);
    let refused = run(CLI, &["list", "--rti", &tcp]);
    assert_eq!(refused.code(), Some(1), "{}", refused.stderr);
    assert!(
        refused.stderr.contains("Unauthorized") && !refused.stderr.contains("hint"),
        "{}",
        refused.stderr
    );
}
