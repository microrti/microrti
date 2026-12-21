//! The README of the repository stays true: its federate is the example that the gates build and that
//! runs here against a real RTI, and its RID is one the server accepts.

use crate::common;

use std::path::Path;

use common::{CHAT, Process, TestRti, cargo_built, run};
use microrti::TransportKind;
use microrti::settings::Rid;

const README: &str = include_str!("../../../README.md");
const EXAMPLE: &str = include_str!("../examples/minimal_federate.rs");

/// The content of the first fenced block of the README that is marked with `language`.
fn block(language: &str) -> &'static str {
    let start = format!("```{language}\n");
    let from =
        README.find(&start).unwrap_or_else(|| panic!("no {language} block in the README")) + start.len();
    let length = README[from..].find("\n```").expect("the end of the block") + 1;
    &README[from..from + length]
}

#[test]
fn the_federate_of_the_readme_is_the_example_file() {
    assert_eq!(block("rust"), EXAMPLE, "copy examples/minimal_federate.rs into the README again");
    let statements = EXAMPLE.lines().filter(|line| line.trim_end().ends_with([';', '{', '}'])).count();
    assert!(statements <= 40, "{statements} lines of code are no longer about thirty");
}

#[test]
fn the_rid_of_the_readme_is_accepted_by_the_server() {
    let rid = Rid::from_toml(block("toml")).expect("the RID of the README");
    let listeners = rid.listeners.expect("listeners");
    let transports: Vec<&str> = listeners.iter().map(|listener| listener.transport.as_str()).collect();
    assert_eq!(transports, ["tcp", "tls", "wss"]);
    assert_eq!((rid.rti_timeout_heart, rid.rti_timeout_purge), (Some(180.0), Some(300.0)));
    // Tables 31 and 32: an idle federate sends a heartbeat every FED_INT_HEART. A heartbeat timeout of
    // the RTI that leaves no room for it turns idle sessions inactive.
    let heartbeat = microrti_client::fedpro::FedProOptions::default().fed_int_heart.as_secs_f64();
    let timeout = rid.rti_timeout_heart.unwrap_or_default();
    assert!(
        timeout >= 2.0 * heartbeat,
        "rti_timeout_heart {timeout} s is too close to FED_INT_HEART {heartbeat} s"
    );
    assert_eq!(rid.authorization.enabled, Some(true));
    assert_eq!(rid.authorization.password_env.as_deref(), Some("MICRORTI_PASSWORD"));
    assert_eq!(rid.admin.listen.as_deref(), Some("https://0.0.0.0:15170"));
    assert!(microrti::AdminListen::parse(rid.admin.listen.as_deref().unwrap_or_default()).is_ok());
}

#[test]
fn the_quick_start_names_what_exists() {
    for command in [
        "cargo run -p microrti --bin microrti -- --listen tcp://127.0.0.1:15164 --admin-listen 127.0.0.1:15170",
        "cargo run -p microrti-examples --bin chat -- --name alice",
        "cargo run -p microrti-examples --bin chat -- --name bob",
        "cargo run -p microrti-cli -- federation watch Chat",
        "docs/ADMIN-API.md",
        "cargo run -p microrti-examples --example minimal_federate",
        "docs/COMPLIANCE.md",
        "NOTICE",
    ] {
        assert!(README.contains(command), "`{command}` is missing in the README");
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for file in [
        "crates/microrti-examples/fom/Chat.xml",
        "crates/microrti-examples/examples/minimal_federate.rs",
        "crates/microrti-examples/src/bin/chat.rs",
        "crates/microrti/microrti.example.toml",
        "docs/ARCHITECTURE.md",
        "docs/CONFORMANCE.md",
        "docs/CONTRIBUTING.md",
        "NOTICE",
    ] {
        assert!(README.contains(file) && root.join(file).is_file(), "{file}");
    }
}

/// The example binary, built by cargo for the profile of this test.
fn example_binary() -> std::path::PathBuf {
    static BINARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    BINARY
        .get_or_init(|| {
            cargo_built(
                &["--package", "microrti-examples", "--example", "minimal_federate"],
                "minimal_federate",
            )
        })
        .clone()
}

#[test]
fn the_federate_of_the_readme_talks_to_a_chat_participant() {
    let rti = TestRti::start();
    let tcp = rti.address(TransportKind::Tcp);
    let mut alice = Process::spawn(CHAT, &["--rti", &tcp, "--name", "alice"]);
    alice.expect_line("alice in the room", |line| line.starts_with("* alice joined Chat at "));

    let mut minimal = Process::spawn(example_binary(), &[&tcp, "3"]);
    alice.expect_line("the hello of the example", |line| line == "<minimal> hello from thirty lines of Rust");
    alice.say("welcome");
    minimal.expect_line("what alice answered", |line| line == "<alice> welcome");
    let minimal = minimal.finish().success();
    assert_eq!((minimal.stdout.len(), minimal.stderr.as_str()), (1, ""), "{:?}", minimal.stdout);

    alice.close_input();
    alice.finish().success();
    // Without an RTI the example ends with the exception, not with a panic.
    let alone = run(example_binary(), &["tcp://127.0.0.1:1"]);
    assert!(!alone.status.success());
    assert!(
        alone.stderr.contains("ConnectionFailed") && !alone.stderr.contains("panicked"),
        "{}",
        alone.stderr
    );
}
