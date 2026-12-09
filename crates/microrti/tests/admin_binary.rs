//! End-to-end: the administration API of the `microrti` binary: its `listening on` line, an environment
//! that is never shown, the log filter changed while it runs, the source of the log level, the stop
//! through the API.

mod common;

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::admin::{Api, raw_session};
use common::{Federate, WAIT, round_trip, wait_until};
use microrti_client::ServiceGroup;

const BINARY: &str = env!("CARGO_BIN_EXE_microrti");

/// A `microrti` process with the API on the loopback interface; its standard error is collected.
struct Process {
    child: Child,
    tcp: String,
    api: Api,
    log: Arc<Mutex<Vec<String>>>,
}

impl Process {
    fn start(environment: &[(&str, &str)]) -> Process {
        let mut command = Command::new(BINARY);
        command
            .args(["-l", "tcp://127.0.0.1:0", "--admin-listen", "127.0.0.1:0"])
            .env_remove("MICRORTI_CONFIG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in environment {
            command.env(name, value);
        }
        let mut child = command.spawn().expect("start microrti");
        let stderr = child.stderr.take().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                sink.lock().unwrap().push(line);
            }
        });
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut listening = Vec::new();
        while listening.len() < 2 {
            let line = lines.next().expect("a listening line").unwrap();
            listening.push(line.strip_prefix("listening on ").expect("listening on").to_owned());
        }
        assert!(listening[0].starts_with("tcp://127.0.0.1:"), "{listening:?}");
        assert!(listening[1].starts_with("http://127.0.0.1:"), "the API comes last: {listening:?}");
        let api = Api::new(&listening[1]);
        Process { child, tcp: listening[0].clone(), api, log }
    }

    fn log_lines(&self, fragment: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|line| line.contains(fragment)).count()
    }

    /// Asks the process to stop through the API and waits for its exit status.
    fn stop(mut self) -> bool {
        let reply = self.api.send("POST", "/v1/server/shutdown", &[], Some(r#"{"grace_seconds": 0}"#));
        assert_eq!(reply.status, 202, "{}", reply.text);
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                wait_until("the last lines of the log", || self.log_lines("microrti stopped") == 1);
                assert_eq!(self.log_lines("the administration API asks the RTI to stop"), 1);
                return status.success();
            }
            if Instant::now() > deadline {
                let _ = self.child.kill();
                panic!("microrti did not stop when asked");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// A test that fails before it stops its process does not leave it running.
impl Drop for Process {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

#[test]
fn the_binary_changes_its_log_filter_and_stops_when_asked() {
    let secret = "admin-e2e-environment-value-4711";
    let process = Process::start(&[("MICRORTI_E2E_SECRET_VALUE", secret)]);
    let api = &process.api;

    // No environment variable is ever shown, neither its name nor its value.
    let environment = api.get("/v1/server/environment");
    assert_eq!(environment.status, 200);
    assert!(!environment.text.contains(secret) && !environment.text.contains("MICRORTI_E2E_SECRET_VALUE"));
    assert!(environment.data()["process"]["executable"].as_str().unwrap().contains("microrti"));

    let row = |key: &str| {
        let rows = api.get("/v1/server/settings").data()["settings"].clone();
        rows.as_array().unwrap().iter().find(|row| row["key"] == key).unwrap().clone()
    };
    let level = row("log_level");
    assert_eq!((level["value"]["text"].as_str(), level["source"].as_str()), (Some("info"), Some("default")));

    // A failed service is logged at debug only: not yet.
    let federate = Federate::connect(&process.tcp);
    round_trip(&federate.rti, ServiceGroup::ALL[0]);
    let reply = api.send("PUT", "/v1/server/log", &[], Some(r#"{"filter": "debug"}"#));
    assert_eq!(reply.data()["filter"], "debug");
    // Now it is.
    round_trip(&federate.rti, ServiceGroup::ALL[0]);
    wait_until("the debug line of the failed service", || {
        process.log_lines("service raised an exception") >= 1
    });
    assert_eq!(process.log_lines("service raised an exception"), 1, "only the call made after the change");
    assert_eq!(api.get("/v1/server").data()["log_level"], "debug");
    let level = row("log_level");
    assert_eq!((level["value"]["text"].as_str(), level["source"].as_str()), (Some("debug"), Some("api")));
    let wrong = api.send("PUT", "/v1/server/log", &[], Some(r#"{"filter": "microrti=loud"}"#));
    assert_eq!((wrong.status, wrong.error()), (400, "invalid_parameter".to_owned()));
    assert_eq!(api.get("/v1/server").data()["log_level"], "debug", "a refused filter changes nothing");

    federate.disconnect();

    // The log names sessions by their public id, never by the identifier of the protocol.
    let address: std::net::SocketAddr = process.tcp.trim_start_matches("tcp://").parse().unwrap();
    let (session, protocol) = raw_session(address);
    session.terminate().unwrap();
    let closed = common::admin::wait_for_event(api, "kind=session_closed", |_| true);
    let _ = closed;
    let publics: Vec<String> = api.get("/v1/events?kind=session_opened").data()["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["session"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(publics.len(), 2, "the federate, then the raw session");
    for public in &publics {
        wait_until("the session in the log", || process.log_lines(&format!("session={public}")) >= 2);
    }
    let log = Arc::clone(&process.log);
    assert!(process.stop(), "the process ends with success when the API stops it");
    let text = log.lock().unwrap().join("\n");
    assert!(!text.contains(&protocol), "the log shows the protocol identifier");
}

#[test]
fn a_log_filter_from_rust_log_has_the_environment_as_its_source() {
    let process = Process::start(&[("RUST_LOG", "warn,microrti=info")]);
    let server = process.api.get("/v1/server").data();
    assert_eq!(server["log_level"], "warn,microrti=info");
    let rows = process.api.get("/v1/server/settings").data()["settings"].clone();
    let level = rows.as_array().unwrap().iter().find(|row| row["key"] == "log_level").unwrap().clone();
    assert_eq!(
        (level["value"]["text"].as_str(), level["source"].as_str()),
        (Some("warn,microrti=info"), Some("environment"))
    );
    assert!(process.stop());
}
