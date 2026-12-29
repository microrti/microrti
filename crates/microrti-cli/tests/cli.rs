//! The binary against a real MicroRTI server: `ping --fedpro` opens one Federate Protocol session per round,
//! connects and disconnects without joining; its exit statuses and the password hints. The commands of
//! the administration API are tested against a stand-in of the API in the other files.

use crate::common;

use std::time::{Duration, Instant};

use common::{ClosedPort, run, run_with};
use microrti::{RtiConfig, RtiServer, RunningServer, ServerSettings, TransportKind};
use microrti_client::{CallbackModel, FomModule, NullFederateAmbassador, RtiAmbassador, RtiConfiguration};

const FOM: &str = r#"<?xml version="1.0"?>
<objectModel xmlns="http://standards.ieee.org/IEEE1516-2025">
  <interactions><interactionClass><name>HLAinteractionRoot</name>
    <interactionClass><name>Probe</name><sharing>PublishSubscribe</sharing>
      <transportation>HLAreliable</transportation><order>Receive</order>
    </interactionClass>
  </interactionClass></interactions>
</objectModel>"#;

fn start(engine: RtiConfig) -> (RunningServer, String) {
    let mut settings = ServerSettings::loopback(&[TransportKind::Tcp]);
    settings.engine = engine;
    let server = RtiServer::start(settings).expect("start the RTI");
    let address = server.local_endpoint(TransportKind::Tcp).expect("the TCP listener");
    (server, address)
}

/// Waits until the server has no session left.
fn wait_for_no_session(server: &RunningServer) {
    let deadline = Instant::now() + common::WAIT;
    while server.status().snapshot().sessions > 0 {
        assert!(Instant::now() < deadline, "sessions left: {:?}", server.status().snapshot());
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn ping_fedpro_connects_and_disconnects_without_joining() {
    let (server, address) = start(RtiConfig::default());
    // A federation with one federate, which the ping must leave alone.
    let creator = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address.clone());
    creator
        .connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration)
        .expect("connect");
    creator.create_federation_execution("Probing", &FomModule::content("Probe.xml", FOM)).expect("create");
    creator.join_federation_execution("creator", "Probing").expect("join");
    let before = server.status().snapshot();
    assert_eq!((before.sessions, before.federates), (1, 1));

    let output = run(&["--json", "ping", "--fedpro", &address, "--count", "2"]).success();
    let answers = output.json_lines();
    assert_eq!(answers.len(), 2, "{output:#?}");
    for answer in &answers {
        assert_eq!(answer["fedpro"], address.as_str());
        let time = |key: &str| answer[key].as_f64().unwrap_or_else(|| panic!("{key} in {answer}"));
        assert!(time("connect_ms") > 0.0 && time("disconnect_ms") >= 0.0, "{answer}");
        // The three times are rounded to microseconds independently.
        assert!(time("total_ms") + 0.01 >= time("connect_ms") + time("disconnect_ms"), "{answer}");
    }
    // Two sessions were opened and both are gone; nobody joined.
    let after = server.status().snapshot();
    assert_eq!(after.sessions_opened, before.sessions_opened + 2, "{after:?}");
    assert_eq!((after.federates, after.federations.clone()), (1, vec!["Probing".to_owned()]));
    let deadline = Instant::now() + common::WAIT;
    while server.status().snapshot().sessions > 1 {
        assert!(Instant::now() < deadline, "the sessions of the ping are still there");
        std::thread::sleep(Duration::from_millis(5));
    }

    let output = run(&["ping", "--fedpro", &address]).success();
    assert!(output.stdout.starts_with(&format!("{address}: connected in ")), "{output:#?}");
    assert!(output.stdout.contains(" ms, disconnected in "), "{output:#?}");

    creator.resign_federation_execution(microrti_client::ResignAction::NoAction).expect("resign");
    creator.destroy_federation_execution("Probing").expect("destroy");
    creator.disconnect().expect("disconnect");
    wait_for_no_session(&server);
}

#[test]
fn ping_fedpro_fails_with_5_when_no_rti_answers() {
    let closed = ClosedPort::new();
    let address = format!("tcp://127.0.0.1:{}", closed.number());
    let started = Instant::now();
    let output = run(&["ping", "--fedpro", &address, "--timeout", "2"]).exit(5);
    assert!(output.stderr.contains(&format!("cannot connect to the RTI at {address}")), "{output:#?}");
    assert!(output.stderr.contains("hint: is a Federate Protocol listener at that address?"), "{output:#?}");
    assert!(started.elapsed() < common::WAIT);
    let output = run(&["--json", "ping", "--fedpro", &address, "--setting", "FED_TIMEOUT_CONNECT=1"]).exit(5);
    assert_eq!(output.json_error()["error"]["code"], "unreachable");
    // A setting the tool cannot use is a wrong command line, found before connecting.
    let output = run(&["ping", "--fedpro", &address, "--setting", "FED_TIMEOUT_CONNECT=soon"]).exit(2);
    assert!(output.stderr.contains("unusable --setting"), "{output:#?}");
    // --setting belongs to --fedpro.
    run(&["ping", "--setting", "FED_TIMEOUT_CONNECT=1"]).exit(2);
}

#[test]
fn a_password_for_an_rti_without_authorization_is_refused_with_4_and_explained() {
    let (server, address) = start(RtiConfig::default());
    let output = run(&["ping", "--fedpro", &address, "--password", "left over"]).exit(4);
    assert!(
        output.stderr.contains(&format!("cannot connect to the RTI at {address}: Unauthorized: ")),
        "{output:#?}"
    );
    let hint = "hint: the password comes from --password or from the environment variable MICRORTI_PASSWORD; this \
                RTI does not require authorization and refuses every password (IEEE 1516.1-2025, 12.5), so leave \
                both out";
    assert!(output.stderr.contains(hint), "{output:#?}");
    let output =
        run_with(&["--json", "ping", "--fedpro", &address], &[("MICRORTI_PASSWORD", "left over")]).exit(4);
    assert_eq!(output.json_error()["error"]["code"], "unauthorized");
    // Without a password the same RTI answers.
    run(&["ping", "--fedpro", &address]).success();
    // The password is only for --fedpro: a ping of the API with MICRORTI_PASSWORD set does not mind it.
    let closed = ClosedPort::new();
    let url = format!("http://127.0.0.1:{}", closed.number());
    run_with(&["--rti", &url, "ping"], &[("MICRORTI_PASSWORD", "left over")]).exit(5);
    wait_for_no_session(&server);
}

#[test]
fn an_rti_with_authorization_takes_the_password() {
    let (server, address) = start(RtiConfig::with_password("sesame"));
    run_with(&["ping", "--fedpro", &address], &[("MICRORTI_PASSWORD", "sesame")]).success();
    let output = run(&["ping", "--fedpro", &address, "--password", "guess"]).exit(4);
    let hint = "hint: the password comes from --password or from the environment variable MICRORTI_PASSWORD; this \
                RTI requires authorization and does not accept that password";
    assert!(output.stderr.contains(hint), "{output:#?}");
    let output = run(&["ping", "--fedpro", &address]).exit(4);
    assert!(
        output.stderr.contains("hint: this RTI requires authorization: give --password or MICRORTI_PASSWORD"),
        "{output:#?}"
    );
    wait_for_no_session(&server);
}
