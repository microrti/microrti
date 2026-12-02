//! The binary of this crate against a real RTI server: its exit codes, `ping`, and `list` with and without a
//! federation execution. The scenarios with federates (`members`, `monitor`, `send`, `destroy`) are in
//! `microrti-examples`, next to the example federates they watch.

use std::process::Command;

use microrti::{RtiServer, ServerSettings, TransportKind};
use microrti_client::{CallbackModel, FomModule, NullFederateAmbassador, RtiAmbassador, RtiConfiguration};

const CLI: &str = env!("CARGO_BIN_EXE_microrti-cli");

const FOM: &str = r#"<?xml version="1.0"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>Probe</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>Receive</order>
    </interactionClass>
  </interactionClass></interactions>
</objectModel>"#;

/// Runs the tool; returns its exit code, standard output and standard error.
fn run(arguments: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(CLI).args(arguments).output().expect("run microrti-cli");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    (output.status.code(), text(&output.stdout), text(&output.stderr))
}

#[test]
fn without_a_command_it_prints_its_usage_and_exits_with_2() {
    let (code, _, stderr) = run(&[]);
    assert_eq!(code, Some(2), "{stderr}");
    assert!(stderr.contains("Usage: microrti-cli"), "{stderr}");
}

#[test]
fn ping_and_list_against_a_running_rti() {
    let server = RtiServer::start(ServerSettings::loopback(&[TransportKind::Tcp])).expect("start the RTI");
    let address = server.local_endpoint(TransportKind::Tcp).expect("the TCP listener");

    let (code, _, stderr) = run(&["ping", "--rti", &address]);
    assert_eq!(code, Some(0), "{stderr}");
    let (code, stdout, stderr) = run(&["list", "--rti", &address, "--json"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stdout.is_empty(), "a fresh RTI has no federation execution: {stdout}");

    let creator = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address.clone());
    creator
        .connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
        .expect("connect");
    creator.create_federation_execution("Probing", &FomModule::content("Probe.xml", FOM)).expect("create");

    let (code, stdout, stderr) = run(&["list", "--rti", &address, "--json"]);
    assert_eq!(code, Some(0), "{stderr}");
    let lines: Vec<serde_json::Value> =
        stdout.lines().map(|line| serde_json::from_str(line).expect("one JSON object per line")).collect();
    assert_eq!(lines.len(), 1, "{stdout}");
    assert_eq!(lines[0]["federation"], "Probing", "{stdout}");

    creator.destroy_federation_execution("Probing").expect("destroy");
    creator.disconnect().expect("disconnect");
}

#[test]
fn ping_fails_with_1_when_no_rti_answers() {
    // Nothing listens on port 1 of the loopback interface.
    let (code, _, stderr) =
        run(&["ping", "--rti", "tcp://127.0.0.1:1", "--setting", "FED_TIMEOUT_CONNECT=2"]);
    assert_eq!(code, Some(1), "{stderr}");
}
