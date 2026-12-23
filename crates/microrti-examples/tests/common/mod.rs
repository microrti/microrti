//! Helpers of the scenario tests: a real RTI server on ports chosen by the system (in this process, or
//! the `microrti` binary as a child), child processes with bounded waits and guaranteed cleanup, and a
//! federate that records its callbacks.
#![allow(dead_code)]

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use microrti::{
    RtiServer, RunningServer, ServerSettings, ServerTls, StatusSnapshot, TlsSettings, TransportKind,
};
use microrti_client::{Callback, CallbackFn, CallbackModel, RtiAmbassador, RtiConfiguration};
use microrti_examples::session::ConnectOptions;

/// Upper bound of every wait. Generous: it only matters when something is broken.
pub const WAIT: Duration = Duration::from_secs(30);

pub const CHAT: &str = env!("CARGO_BIN_EXE_chat");
pub const RESTAURANT: &str = env!("CARGO_BIN_EXE_restaurant");

/// The binary of the operator tool, from the crate `microrti-cli`. Cargo gives a test the binaries of its
/// own crate only, so this one is built (or found up to date) with cargo, once per test process.
pub fn cli() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        cargo_built(&["-p", "microrti-cli", "--bin", "microrti-cli"], "microrti-cli")
            .to_string_lossy()
            .into_owned()
    })
}

/// The federation executions of the RTI at `address`, as `name<TAB>time representation`, from the report of
/// List Federation Executions (4.7, 4.8).
pub fn federation_executions(address: &str) -> Vec<String> {
    let session = ConnectOptions::to(address).connect(CallbackModel::Evoked).expect("connect");
    session.rti.list_federation_executions().expect("List Federation Executions");
    let report = session
        .wait_for("the report of the federation executions", WAIT, |callback| match callback {
            Callback::ReportFederationExecutions { report } => Some(report.clone()),
            _ => None,
        })
        .expect("Report Federation Executions");
    session.disconnect().expect("disconnect");
    report
        .iter()
        .map(|execution| {
            format!("{}\t{}", execution.federation_execution_name, execution.logical_time_implementation_name)
        })
        .collect()
}

/// The federates joined to `federation`, as `name<TAB>type`, from the report of List Federation Execution
/// Members (4.9, 4.10).
pub fn federation_members(address: &str, federation: &str) -> Vec<String> {
    let session = ConnectOptions::to(address).connect(CallbackModel::Evoked).expect("connect");
    session.rti.list_federation_execution_members(federation).expect("List Federation Execution Members");
    let report = session
        .wait_for("the report of the members", WAIT, |callback| match callback {
            Callback::ReportFederationExecutionMembers { federation_name, report }
                if federation_name == federation =>
            {
                Some(report.clone())
            }
            _ => None,
        })
        .expect("Report Federation Execution Members");
    session.disconnect().expect("disconnect");
    report.iter().map(|member| format!("{}\t{}", member.federate_name, member.federate_type)).collect()
}

/// The Restaurant FOM module file of the repository.
pub const RESTAURANT_FOM_FILE: &str =
    concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");

/// The FOM module file of the chat example.
pub const CHAT_FOM_FILE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fom/Chat.xml");

/// The four transports of 12.13.5.
pub const ALL_TRANSPORTS: [TransportKind; 4] =
    [TransportKind::Tcp, TransportKind::Tls, TransportKind::WebSocket, TransportKind::WebSocketSecure];

/// Polls `condition` until it holds; panics after [`WAIT`].
pub fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + WAIT;
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting until {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A file in the temporary directory, removed on drop.
pub struct TempFile {
    pub path: PathBuf,
}

impl TempFile {
    pub fn new(name: &str, content: &str) -> TempFile {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("microrti-examples-{}-{unique}-{name}", std::process::id()));
        std::fs::write(&path, content).expect("write a temporary file");
        TempFile { path }
    }

    pub fn text(&self) -> String {
        self.path.display().to_string()
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// A self-signed certificate for `localhost` and `127.0.0.1` as PEM files: the certificate (which is
/// also the trust anchor of the federates) and its private key.
pub struct TestCertificate {
    pub certificate_pem: String,
    pub key_pem: String,
    pub certificate: TempFile,
    pub key: TempFile,
}

impl TestCertificate {
    pub fn generate() -> TestCertificate {
        let names = vec!["localhost".to_owned(), "127.0.0.1".to_owned()];
        let generated = rcgen::generate_simple_self_signed(names).expect("generate a certificate");
        let (certificate_pem, key_pem) = (generated.cert.pem(), generated.signing_key.serialize_pem());
        let certificate = TempFile::new("certificate.pem", &certificate_pem);
        let key = TempFile::new("key.pem", &key_pem);
        TestCertificate { certificate_pem, key_pem, certificate, key }
    }
}

/// A real RTI server in this process, with one listener per transport on the loopback interface.
pub struct TestRti {
    server: RunningServer,
    pub certificate: TestCertificate,
}

impl TestRti {
    pub fn start() -> TestRti {
        TestRti::with(|_| {})
    }

    /// An RTI whose settings `customize` may change before the start.
    pub fn with(customize: impl FnOnce(&mut ServerSettings)) -> TestRti {
        let certificate = TestCertificate::generate();
        let mut settings = ServerSettings::loopback(&ALL_TRANSPORTS);
        settings.tls = TlsSettings::Pem(ServerTls::from_pem(
            certificate.certificate_pem.clone(),
            certificate.key_pem.clone(),
        ));
        customize(&mut settings);
        let server = RtiServer::start(settings).expect("start the RTI server");
        TestRti { server, certificate }
    }

    /// The RTI address of the listener of a transport.
    pub fn address(&self, transport: TransportKind) -> String {
        self.server.local_endpoint(transport).expect("a listener of that transport")
    }

    /// The URL of the administration API, for an RTI started with one.
    #[allow(dead_code)]
    pub fn admin_endpoint(&self) -> String {
        self.server.admin_endpoint().expect("an RTI started with its administration API")
    }

    /// The PEM file with the trust anchor of the `tls` and `wss` listeners.
    pub fn anchor(&self) -> String {
        self.certificate.certificate.text()
    }

    pub fn snapshot(&self) -> StatusSnapshot {
        self.server.status().snapshot()
    }

    /// Waits until the numbers of the server satisfy `condition`; panics after [`WAIT`].
    pub fn wait_until(&self, what: &str, condition: impl Fn(&StatusSnapshot) -> bool) -> StatusSnapshot {
        wait_until(what, || condition(&self.snapshot()));
        self.snapshot()
    }
}

/// What a child process left behind.
pub struct Finished {
    pub status: ExitStatus,
    /// Every line of the standard output, from the start of the process.
    pub stdout: Vec<String>,
    pub stderr: String,
}

impl Finished {
    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }

    /// Panics unless the process ended with exit status 0.
    pub fn success(self) -> Finished {
        assert!(
            self.status.success(),
            "{}\nstdout: {:#?}\nstderr: {}",
            self.status,
            self.stdout,
            self.stderr
        );
        self
    }

    pub fn has_line(&self, accept: impl Fn(&str) -> bool) -> bool {
        self.stdout.iter().any(|line| accept(line))
    }

    /// The lines of the standard output as JSON objects.
    pub fn json(&self) -> Vec<serde_json::Value> {
        self.stdout.iter().map(|line| json(line)).collect()
    }
}

/// Parses one line of JSON output.
pub fn json(line: &str) -> serde_json::Value {
    serde_json::from_str(line).unwrap_or_else(|error| panic!("not JSON ({error}): {line}"))
}

/// A child process whose standard output is read line by line. It is killed when the test ends before
/// it does.
pub struct Process {
    name: String,
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<String>,
    seen: Vec<String>,
    errors: Arc<Mutex<String>>,
    error_reader: Option<JoinHandle<()>>,
}

impl Process {
    pub fn spawn(program: impl AsRef<OsStr>, arguments: &[&str]) -> Process {
        let program = program.as_ref();
        let name = format!(
            "{} {}",
            Path::new(program).file_name().unwrap_or(program).display(),
            arguments.join(" ")
        );
        let mut child = Command::new(program)
            .args(arguments)
            .env_remove("MICRORTI_PASSWORD")
            .env_remove("MICRORTI_CONFIG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("cannot start {name}: {error}"));
        let stdin = child.stdin.take();
        let (sender, lines) = mpsc::channel();
        let out = child.stdout.take().expect("stdout of the child");
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let errors = Arc::new(Mutex::new(String::new()));
        let sink = Arc::clone(&errors);
        let err = child.stderr.take().expect("stderr of the child");
        let error_reader = std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                let mut text = sink.lock().unwrap();
                text.push_str(&line);
                text.push('\n');
            }
        });
        Process { name, child, stdin, lines, seen: Vec::new(), errors, error_reader: Some(error_reader) }
    }

    /// Writes one line to the standard input of the child.
    pub fn say(&mut self, line: &str) {
        let stdin = self.stdin.as_mut().expect("the input is still open");
        writeln!(stdin, "{line}").and_then(|()| stdin.flush()).unwrap_or_else(|error| {
            panic!("cannot write to {}: {error}\nstderr: {}", self.name, self.stderr())
        });
    }

    /// Ends the standard input of the child.
    pub fn close_input(&mut self) {
        self.stdin = None;
    }

    pub fn stderr(&self) -> String {
        self.errors.lock().unwrap().clone()
    }

    fn next_line(&mut self, what: &str, deadline: Instant) -> String {
        match self.lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(line) => {
                self.seen.push(line.clone());
                line
            }
            Err(reason) => {
                let why = match reason {
                    RecvTimeoutError::Timeout => "timed out",
                    RecvTimeoutError::Disconnected => "the output ended",
                };
                panic!(
                    "{}: {why} waiting for {what}\nstdout so far: {:#?}\nstderr: {}",
                    self.name,
                    self.seen,
                    self.stderr()
                );
            }
        }
    }

    /// Reads lines until `accept` takes one, and returns it; panics after [`WAIT`]. Lines are consumed in
    /// order: the next call goes on after the line returned.
    pub fn expect_line(&mut self, what: &str, accept: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + WAIT;
        loop {
            let line = self.next_line(what, deadline);
            if accept(&line) {
                return line;
            }
        }
    }

    /// Reads lines until `done` says so for one, and returns all of them; panics after [`WAIT`].
    pub fn read_until(&mut self, what: &str, mut done: impl FnMut(&str) -> bool) -> Vec<String> {
        let deadline = Instant::now() + WAIT;
        let mut lines = Vec::new();
        loop {
            let line = self.next_line(what, deadline);
            let last = done(&line);
            lines.push(line);
            if last {
                return lines;
            }
        }
    }

    #[cfg(unix)]
    fn signal(&self, signal: &str) {
        let pid = self.child.id().to_string();
        let sent = Command::new("kill").args([signal, &pid]).status().expect("run kill");
        assert!(sent.success(), "kill {signal} {pid} ({})", self.name);
    }

    /// Sends SIGTERM: what Ctrl-C does to the tools, without a terminal.
    #[cfg(unix)]
    pub fn terminate(&self) {
        self.signal("-TERM");
    }

    /// Sends SIGSTOP: the process and its connections stay, but it does nothing until [`Process::resume`].
    #[cfg(unix)]
    pub fn pause(&self) {
        self.signal("-STOP");
    }

    /// Sends SIGCONT to a process stopped by [`Process::pause`].
    #[cfg(unix)]
    pub fn resume(&self) {
        self.signal("-CONT");
    }

    /// Sends SIGKILL, or terminates the process on Windows: it ends without a chance to say anything to the RTI.
    pub fn kill(&mut self) {
        self.child.kill().expect("kill the child");
        let _ = self.wait();
    }

    /// Whether the child exits within `time`. Never panics on a child that is still running.
    pub fn exits_within(&mut self, time: Duration) -> bool {
        let deadline = Instant::now() + time;
        loop {
            if self.child.try_wait().expect("wait for the child").is_some() {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for the child to exit; panics after [`WAIT`].
    pub fn wait(&mut self) -> ExitStatus {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(status) = self.child.try_wait().expect("wait for the child") {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "{} did not exit\nstdout so far: {:#?}\nstderr: {}",
                self.name,
                self.seen,
                self.stderr()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Ends the input, waits for the child to exit and returns everything it wrote.
    pub fn finish(mut self) -> Finished {
        self.close_input();
        let status = self.wait();
        let deadline = Instant::now() + WAIT;
        while let Ok(line) = self.lines.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            self.seen.push(line);
        }
        if let Some(reader) = self.error_reader.take() {
            let _ = reader.join();
        }
        Finished { status, stdout: std::mem::take(&mut self.seen), stderr: self.stderr() }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs a program to its end, with nothing on its standard input.
pub fn run(program: impl AsRef<OsStr>, arguments: &[&str]) -> Finished {
    Process::spawn(program, arguments).finish()
}

/// Builds one target with cargo, for the profile of this test, and returns the executable cargo names.
///
/// The path comes from cargo's own report (`--message-format=json`), not from the place of the test
/// executable: the layout of the target directory is not the same in every cargo version.
pub fn cargo_built(selection: &[&str], name: &str) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = Command::new(cargo);
    build.args(["build", "--quiet", "--message-format=json"]).args(selection);
    if !cfg!(debug_assertions) {
        build.arg("--release");
    }
    let output = build.current_dir(env!("CARGO_MANIFEST_DIR")).output().expect("run cargo build");
    assert!(output.status.success(), "cargo build failed:\n{}", String::from_utf8_lossy(&output.stderr));
    let executable = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact" && message["target"]["name"] == name)
        .filter_map(|message| message["executable"].as_str().map(PathBuf::from))
        .next_back();
    let executable = executable.unwrap_or_else(|| panic!("cargo build reported no executable named {name}"));
    assert!(executable.is_file(), "{} is missing after cargo build", executable.display());
    executable
}

/// The `microrti` binary of the server crate, built for the profile of this test.
///
/// Cargo hands a test the binaries of its own package only, so the RTI is built here, once per test
/// binary, into the same target directory (a no-op when it is up to date).
pub fn microrti_binary() -> PathBuf {
    static BINARY: OnceLock<PathBuf> = OnceLock::new();
    BINARY.get_or_init(|| cargo_built(&["--package", "microrti", "--bin", "microrti"], "microrti")).clone()
}

/// The real `microrti` binary as a child process.
pub struct RtiProcess {
    pub process: Process,
    /// The addresses it announced, one per `--listen` argument, in that order.
    pub addresses: Vec<String>,
}

impl RtiProcess {
    pub fn start(arguments: &[&str]) -> RtiProcess {
        let listeners = arguments.iter().filter(|argument| **argument == "--listen").count();
        let mut process = Process::spawn(microrti_binary(), arguments);
        let mut addresses = Vec::new();
        while addresses.len() < listeners {
            let line =
                process.expect_line("the address of a listener", |line| line.starts_with("listening on "));
            addresses.push(line["listening on ".len()..].to_owned());
        }
        RtiProcess { process, addresses }
    }

    /// The address announced for a scheme (`tcp`, `tls`, `ws`, `wss`).
    pub fn address(&self, scheme: &str) -> String {
        let prefix = format!("{scheme}://");
        let found = self.addresses.iter().find(|address| address.starts_with(&prefix));
        found.unwrap_or_else(|| panic!("no {scheme} listener in {:?}", self.addresses)).clone()
    }

    /// Stops the RTI with SIGTERM and checks that it ends in an orderly way. Windows has no such signal:
    /// the process is ended.
    #[cfg(not(unix))]
    pub fn stop(mut self) {
        self.process.kill();
    }

    /// Stops the RTI with SIGTERM and checks that it ends in an orderly way.
    #[cfg(unix)]
    pub fn stop(self) {
        self.process.terminate();
        let end = self.process.finish();
        assert!(end.status.success(), "microrti after SIGTERM: {}\n{}", end.status, end.stderr);
    }
}

/// A federate in this process: an RTI ambassador plus a federate ambassador that records every callback.
pub struct Federate {
    pub rti: RtiAmbassador,
    received: Arc<Mutex<Vec<Callback>>>,
}

impl Federate {
    /// Connects to `address`; `anchor` is the trust anchor file for `tls` and `wss`.
    pub fn connect(address: &str, anchor: Option<&str>, model: CallbackModel) -> Federate {
        let received = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&received);
        let ambassador = CallbackFn::new(move |callback: Callback| {
            sink.lock().unwrap().push(callback);
            Ok(())
        });
        let settings = anchor.map(|file| format!("TLS_TRUST_ANCHORS={file}\n")).unwrap_or_default();
        let configuration =
            RtiConfiguration::new().with_rti_address(address).with_additional_settings(settings);
        let rti = RtiAmbassador::new();
        rti.connect_with_configuration(ambassador, model, &configuration)
            .unwrap_or_else(|error| panic!("connect to {address}: {error}"));
        Federate { rti, received }
    }

    /// Every callback received so far, oldest first.
    pub fn callbacks(&self) -> Vec<Callback> {
        self.received.lock().unwrap().clone()
    }

    pub fn count(&self, predicate: impl Fn(&Callback) -> bool) -> usize {
        self.received.lock().unwrap().iter().filter(|callback| predicate(callback)).count()
    }

    /// Lets the callbacks that are due arrive: evokes them in the EVOKED model, waits a moment otherwise.
    pub fn pump(&self) {
        if self.rti.callback_model() == Some(CallbackModel::Evoked) {
            let _ = self.rti.evoke_multiple_callbacks(Duration::from_millis(5), Duration::from_millis(50));
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Waits for a callback that satisfies `predicate` and returns it; panics after [`WAIT`].
    pub fn wait_for(&self, what: &str, predicate: impl Fn(&Callback) -> bool) -> Callback {
        let deadline = Instant::now() + WAIT;
        loop {
            if let Some(found) = self.received.lock().unwrap().iter().find(|callback| predicate(callback)) {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}; got {:#?}", self.callbacks());
            self.pump();
        }
    }
}
