//! End-to-end: the administration API of the `microrti` binary: its `listening on` line, the token it
//! generates and the file it leaves it in, an environment that is never shown, the log filter changed while
//! it runs, the source of the log level, the stop through the API.

use crate::common;

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use common::admin::{Api, raw_session};
use common::{Federate, TempDirectory, TempFile, WAIT, round_trip, wait_until};
use microrti_admin_proto::token_file;
use microrti_client::ServiceGroup;

const BINARY: &str = env!("CARGO_BIN_EXE_microrti");

/// A child process, killed when the test ends before it does, whatever it was doing.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// A `microrti` process with the API on the loopback interface; its standard error is collected. The
/// token it generates goes to a temporary directory, and the client sends it.
struct Process {
    child: Running,
    tcp: String,
    api: Api,
    log: Arc<Mutex<Vec<String>>>,
    /// The lines of the standard output.
    listening: Vec<String>,
    tokens: TempDirectory,
    token: PathBuf,
}

impl Process {
    fn start(environment: &[(&str, &str)]) -> Process {
        Process::start_with(&[], environment)
    }

    fn start_with(arguments: &[&str], environment: &[(&str, &str)]) -> Process {
        let tokens = TempDirectory::new("tokens");
        let mut command = Command::new(BINARY);
        command
            .args(["-l", "tcp://127.0.0.1:0", "--admin-listen", "127.0.0.1:0"])
            .args(arguments)
            .env_remove("MICRORTI_CONFIG")
            .env_remove("RUST_LOG")
            .env(token_file::DIRECTORY_VARIABLE, &tokens.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for (name, value) in environment {
            command.env(name, value);
        }
        // Guarded from now on: the checks of the start may fail.
        let mut child = Running(command.spawn().expect("start microrti"));
        let stderr = child.0.stderr.take().unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                sink.lock().unwrap().push(line);
            }
        });
        let mut lines = BufReader::new(child.0.stdout.take().unwrap()).lines();
        let mut listening = Vec::new();
        while listening.len() < 2 {
            let line = lines.next().expect("a listening line").unwrap();
            listening.push(line.strip_prefix("listening on ").expect("listening on").to_owned());
        }
        assert!(listening[0].starts_with("tcp://127.0.0.1:"), "{listening:?}");
        assert!(listening[1].starts_with("http://127.0.0.1:"), "the API comes last: {listening:?}");
        // The token is there before the server says that it listens.
        let address = listening[1].trim_start_matches("http://").parse().unwrap();
        let token = tokens.0.join(token_file::file_name(address));
        let mut api = Api::new(&listening[1]);
        if arguments.is_empty() {
            let text = std::fs::read_to_string(&token).expect("the file of the token");
            api = api.token(text.strip_suffix('\n').expect("a line"));
        }
        Process { child, tcp: listening[0].clone(), api, log, listening, tokens, token }
    }

    /// The generated token.
    fn secret(&self) -> String {
        std::fs::read_to_string(&self.token).unwrap().trim().to_owned()
    }

    fn log_lines(&self, fragment: &str) -> usize {
        self.log.lock().unwrap().iter().filter(|line| line.contains(fragment)).count()
    }

    /// Asks the process to stop through the API and waits for its exit status.
    fn stop(&mut self) -> bool {
        let reply = self.api.send("POST", "/v1/server/shutdown", &[], Some(r#"{"grace_seconds": 0}"#));
        assert_eq!(reply.status, 202, "{}", reply.text);
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.0.try_wait().unwrap() {
                wait_until("the last lines of the log", || self.log_lines("microrti stopped") == 1);
                assert_eq!(self.log_lines("the administration API asks the RTI to stop"), 1);
                return status.success();
            }
            if Instant::now() > deadline {
                panic!("microrti did not stop when asked");
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[test]
fn the_binary_changes_its_log_filter_and_stops_when_asked() {
    let secret = "admin-e2e-environment-value-4711";
    let mut process = Process::start(&[("MICRORTI_E2E_SECRET_VALUE", secret)]);
    let api = &process.api.clone();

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
    let mut process = Process::start(&[("RUST_LOG", "warn,microrti=info")]);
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

#[test]
fn the_server_leaves_the_token_it_generates_to_its_user_only() {
    let mut process = Process::start(&[("RUST_LOG", "trace")]);
    let secret = process.secret();
    assert_eq!(secret.len(), 64);
    assert!(secret.bytes().all(|byte| byte.is_ascii_hexdigit()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&process.token), mode(&process.tokens.0)), (0o600, 0o700));
    }
    assert_eq!(std::fs::read_dir(&process.tokens.0).unwrap().count(), 1, "no temporary file is left");

    // Nobody passes without it, but for the health probe; with it, everything.
    let anonymous = process.api.without_token();
    assert_eq!(anonymous.get("/healthz").status, 200);
    for (method, path) in
        [("GET", "/v1/server"), ("GET", "/v1/openapi.json"), ("POST", "/v1/server/shutdown")]
    {
        let refused = anonymous.send(method, path, &[], None);
        assert_eq!((refused.status, refused.error()), (401, "unauthenticated".to_owned()), "{path}");
    }
    let settings = process.api.get("/v1/server/settings");
    let rows = settings.data()["settings"].clone();
    let row = rows.as_array().unwrap().iter().find(|row| row["key"] == "admin.admin_token").unwrap().clone();
    assert_eq!(row["value"]["text"], "<generated>");

    // No answer shows it, whether or not it was presented, nor does the log, even at its most talkative.
    for path in [
        "/v1/server",
        "/v1/server/settings",
        "/v1/server/environment",
        "/v1/server/authorization",
        "/v1/server/dump",
        "/v1/events",
        "/v1/openapi.json",
        "/v1/nothing",
    ] {
        for client in [&process.api, &anonymous] {
            assert!(!client.get(path).text.contains(&secret), "{path}");
        }
    }
    // Nor what signs the page in.
    let ticket = process.api.send("POST", "/v1/page/ticket", &[], None).data()["ticket"].clone();
    let body = serde_json::json!({ "ticket": ticket }).to_string();
    let token = anonymous.send("POST", "/v1/page/token", &[], Some(&body)).data()["token"].clone();
    let page = process.api.token(token.as_str().unwrap());
    assert_eq!(page.get("/v1/caller").data()["role"], "admin");
    let secrets = [secret.as_str(), ticket.as_str().unwrap(), token.as_str().unwrap()];
    let path = process.token.clone();
    wait_until("the path of the token in the log", || {
        process.log_lines(&format!("file={}", path.display())) == 1
    });
    assert!(!process.listening.iter().any(|line| line.contains(&secret)));
    assert!(process.stop());
    let log = process.log.lock().unwrap().join("\n");
    assert!(!secrets.iter().any(|secret| log.contains(secret)), "the log shows a token");
    assert!(!path.exists(), "the file goes with the server");

    // Another start, another token.
    let mut other = Process::start(&[]);
    assert_ne!(other.secret(), secret);
    assert_eq!(other.api.token(&secret).get("/v1/server").status, 401);
    // The file of a server that came after is not removed.
    std::fs::write(&other.token, "another token\n").unwrap();
    assert!(other.stop());
    assert_eq!(std::fs::read_to_string(&other.token).unwrap(), "another token\n");
}

#[test]
fn a_server_that_is_given_a_token_generates_none() {
    for (option, status) in [("--admin-token-file", 202), ("--admin-reader-token-file", 403)] {
        let token = TempFile::new("given.token", "a-given-token\n");
        let mut process = Process::start_with(&[option, &token.path_text()], &[]);
        assert!(!process.tokens.0.exists(), "{option}: nothing is written");
        assert_eq!(process.api.get("/v1/server").status, 401);
        process.api = process.api.token("a-given-token");
        assert_eq!(process.api.get("/v1/server").status, 200);
        let stopping = process.api.send("POST", "/v1/server/shutdown", &[], None);
        assert_eq!(stopping.status, status, "{option}: {}", stopping.text);
    }
}

/// Runs the binary until it ends; its exit status, standard output and standard error.
fn run(arguments: &[&str], tokens: &Path) -> (Option<i32>, String, String) {
    let child = Command::new(BINARY)
        .args(["-l", "tcp://127.0.0.1:0"])
        .args(arguments)
        .env_remove("MICRORTI_CONFIG")
        .env_remove("RUST_LOG")
        .env(token_file::DIRECTORY_VARIABLE, tokens)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start microrti");
    let mut child = Running(child);
    let text = |stream: Option<&mut dyn Read>| {
        let mut bytes = Vec::new();
        stream.expect("a pipe").read_to_end(&mut bytes).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "microrti goes on running with {arguments:?}");
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let stdout = text(child.0.stdout.as_mut().map(|stream| stream as &mut dyn Read));
    let stderr = text(child.0.stderr.as_mut().map(|stream| stream as &mut dyn Read));
    (status.code(), stdout, stderr)
}

/// A check that fails while a server starts, in a test, does not leave the server running.
#[test]
fn a_server_whose_start_a_test_gives_up_is_stopped() {
    let elsewhere = TempDirectory::new("elsewhere");
    let path = elsewhere.0.display().to_string();
    // The token goes elsewhere than where the start looks for it, once the server listens.
    let given_up = std::panic::catch_unwind(|| Process::start(&[(token_file::DIRECTORY_VARIABLE, &path)]));
    assert!(given_up.is_err(), "the file of the token is not there");
    // Its name has the port: nobody listens on it any more.
    let file = std::fs::read_dir(&elsewhere.0).unwrap().next().expect("the file of the token").unwrap();
    let name = file.file_name().into_string().unwrap();
    let port = name.trim_start_matches("admin-127.0.0.1-").split(['.', '-']).next().unwrap();
    let address = format!("127.0.0.1:{port}");
    let reached = std::net::TcpStream::connect(&address);
    assert!(reached.is_err(), "a server still listens on {address}");
}

#[test]
fn a_server_that_cannot_leave_its_token_does_not_start() {
    // A file where the directory should be.
    let file = TempFile::new("not-a-directory", "");
    let (status, stdout, stderr) = run(&["--admin-listen", "127.0.0.1:0"], &file.path.join("tokens"));
    assert_eq!(status, Some(1), "{stderr}");
    assert_eq!(stdout, "", "it does not listen");
    assert!(
        stderr.contains("microrti: cannot start the administration API: cannot write the token"),
        "{stderr}"
    );
    assert!(stderr.contains("admin_token_file") && stderr.contains("MICRORTI_TOKEN_DIRECTORY"), "{stderr}");
}

#[test]
fn a_server_that_does_not_start_leaves_no_token() {
    // Another server holds the Federate Protocol address.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let listen = format!("tcp://{}", taken.local_addr().unwrap());
    let tokens = TempDirectory::new("tokens");
    let (status, stdout, stderr) = run(&["-l", &listen, "--admin-listen", "127.0.0.1:0"], &tokens.0);
    assert_eq!((status, stdout.as_str()), (Some(1), ""), "{stderr}");
    assert!(stderr.contains("cannot open the listeners"), "{stderr}");
    assert_eq!(std::fs::read_dir(&tokens.0).unwrap().count(), 0, "the token is removed");
}

#[test]
fn plain_http_on_the_network_is_warned_about() {
    let warned = |listen: &str| {
        let token = TempFile::new("network.token", "a-network-token\n");
        let tokens = TempDirectory::new("tokens");
        let path = token.path_text();
        // An address for documentation (RFC 5737), which no host has: the server says what it thinks of it,
        // then cannot listen on it.
        let arguments = ["--tls-self-signed", "--admin-listen", listen, "--admin-token-file", &path];
        let (_, _, stderr) = run(&arguments, &tokens.0);
        assert!(stderr.contains("cannot listen on"), "{stderr}");
        assert!(!stderr.contains("a-network-token"), "{stderr}");
        stderr.contains("WARN") && stderr.contains("the tokens travel in clear, use https://")
    };
    assert!(warned("http://192.0.2.1:0"));
    assert!(!warned("https://192.0.2.1:0"));
}
