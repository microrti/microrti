//! End-to-end: the `microrti` binary itself: help, version, `check-config`, and a child process that
//! serves a federate and stops on SIGTERM.

use crate::common;

use std::process::{Command, Output};

use common::TempFile;
use microrti::ServerSettings;

const BINARY: &str = env!("CARGO_BIN_EXE_microrti");
const EXAMPLE_RID: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/microrti.example.toml");

/// Runs the binary to its end. Only used with arguments that make it exit on its own.
fn microrti(arguments: &[&str]) -> Output {
    Command::new(BINARY)
        .args(arguments)
        .env_remove("MICRORTI_CONFIG")
        .env_remove("RUST_LOG")
        .output()
        .expect("run the microrti binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn check_config_accepts_the_example_rid() {
    let output = microrti(&["check-config", EXAMPLE_RID]);
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains("the settings are valid"), "{shown}");
    assert!(shown.contains("transport = \"tcp\"\naddress = \"0.0.0.0:15164\""), "{shown}");
    assert!(shown.contains("rti_timeout_heart = 180\nrti_timeout_purge = 600"), "{shown}");
    assert!(shown.contains("# no save_directory: federation saves are kept in memory"), "{shown}");
    assert!(
        shown.contains(
            "\nfom_urls = \"all\"\n# FOM modules and MIMs named by file:, http: or https: URL are read \
             wherever they are"
        ),
        "{shown}"
    );
    assert!(shown.contains("\nfom_url_timeout = 30\n# no fom_url_root_certificates"), "{shown}");
    assert!(!shown.contains("only the regular files in"), "{shown}");
    // What is printed is itself a RID with the same meaning: the example spells out the defaults.
    assert_eq!(ServerSettings::from_toml(&shown), Ok(ServerSettings::default()));
}

#[test]
fn the_example_rid_documents_every_setting_with_its_default() {
    let example = std::fs::read_to_string(EXAMPLE_RID).unwrap();
    assert_eq!(ServerSettings::from_toml(&example), Ok(ServerSettings::default()));
    // Every commented-out default, once uncommented, is accepted and changes nothing.
    let mut spelled_out = example.clone();
    for key in [
        "log_level",
        "tick_period_ms",
        "max_message_size",
        "rti_timeout_heart",
        "rti_timeout_purge",
        "fom_urls",
        "fom_url_timeout",
        "federate_host_names",
        "tls_handshakes_per_address",
        "authorizer",
        "name",
        "allowed_origins",
        "last_values",
        "event_log_capacity",
        "event_log_files_to_keep",
        "event_log_max_file_size_mb",
        "trace_directory",
    ] {
        let commented = format!("\n# {key} = ");
        assert!(spelled_out.contains(&commented), "the example lacks the default of {key}");
        spelled_out = spelled_out.replace(&commented, &format!("\n{key} = "));
    }
    assert_eq!(ServerSettings::from_toml(&spelled_out), Ok(ServerSettings::default()));
    // The settings without a default are at least shown.
    for key in [
        "tls_certificate_chain",
        "tls_private_key",
        "tls_self_signed",
        "password_env",
        "password_file",
        "password = ",
        "save_directory",
        "fom_url_directory",
        "fom_url_root_certificates",
        "RTI_TIMEOUT_HEART",
        "RTI_TIMEOUT_PURGE",
        "\"tls\"",
        "\"ws\"",
        "\"wss\"",
        "[admin]",
        "listen = ",
        "reader_token_file",
        "reader_token_env",
        "admin_token_file",
        "admin_token_env",
        "event_log_directory",
    ] {
        assert!(example.contains(key), "the example does not mention {key}");
    }
}

#[test]
fn the_command_line_bounds_the_tls_handshakes_of_an_address() {
    let output = microrti(&["check-config", "--tls-handshakes-per-address", "2"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("\ntls_handshakes_per_address = 2\n"), "{}", stdout(&output));
    let output = microrti(&["check-config", "--tls-handshakes-per-address", "0"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("invalid setting `tls_handshakes_per_address`"), "{}", stderr(&output));
}

#[test]
fn the_command_line_chooses_what_the_host_of_a_federate_says() {
    let output = microrti(&["check-config", "--federate-host-names", "local"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("\nfederate_host_names = \"local\"\n"), "{}", stdout(&output));
    let output = microrti(&["check-config", "--federate-host-names", "names"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("invalid setting `federate_host_names`: `names`"),
        "{}",
        stderr(&output)
    );
}

/// The resolved path of `directory`, as an operator writes it: without the `\\?\` that Windows adds.
fn resolved(directory: &std::path::Path) -> String {
    let path = std::fs::canonicalize(directory).unwrap().display().to_string();
    path.strip_prefix(r"\\?\").map(str::to_owned).unwrap_or(path)
}

/// `text` as `check-config` writes it: a literal string when it has backslashes, as the paths of Windows.
fn toml_text(text: &str) -> String {
    if text.contains('\\') { format!("'{text}'") } else { format!("\"{text}\"") }
}

#[test]
fn check_config_refuses_an_administration_listener_it_cannot_secure() {
    // Other hosts can reach it, and nobody needs a token.
    let output = microrti(&["check-config", "--admin-listen", "0.0.0.0:15170"]);
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    assert!(stderr(&output).contains("invalid setting `admin.listen`"), "{}", stderr(&output));
    assert!(stderr(&output).contains("needs a token"), "{}", stderr(&output));
    // HTTPS without the certificate of the tls and wss listeners.
    let output = microrti(&["check-config", "--admin-listen", "https://127.0.0.1:15170"]);
    assert_eq!(output.status.code(), Some(2), "{}", stdout(&output));
    assert!(stderr(&output).contains("needs a certificate"), "{}", stderr(&output));
    // With a token and a certificate, both are accepted, and the token stays out of the output.
    let token = TempFile::new("check-config-admin.token", "check-config-secret\n");
    let output = microrti(&[
        "check-config",
        "--admin-listen",
        "https://0.0.0.0:15170",
        "--tls-self-signed",
        "--admin-token-file",
        &token.path_text(),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains("[admin]\nlisten = \"https://0.0.0.0:15170\"\n"), "{shown}");
    assert!(shown.contains(&format!("admin_token_file = {}", toml_text(&token.path_text()))), "{shown}");
    assert!(!shown.contains("check-config-secret"), "{shown}");
    // Over plain HTTP, the token of a listener other hosts reach travels in clear.
    assert!(!shown.contains("travel in clear"), "{shown}");
    let output = microrti(&[
        "check-config",
        "--admin-listen",
        "0.0.0.0:15170",
        "--admin-token-file",
        &token.path_text(),
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("the tokens travel in clear, use https://"), "{}", stdout(&output));
    // On the loopback interface without a token, the RTI generates one when it starts.
    let output = microrti(&["check-config", "--admin-listen", "127.0.0.1:15170"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("the RTI generates an admin token at each start"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn check_config_applies_the_command_line_over_the_file() {
    // A save directory that does not exist yet and can be created.
    let base = TempFile::new("check-config", "");
    std::fs::remove_file(&base.path).unwrap();
    let saves = base.path.join("saves").display().to_string();
    let output = microrti(&[
        "check-config",
        EXAMPLE_RID,
        "--listen",
        "ws://127.0.0.1:0",
        "-l",
        "wss://[::1]:8443",
        "--tls-self-signed",
        "--rti-timeout-heart",
        "2.5",
        "--tick-period-ms",
        "20",
        "--log-level",
        "debug",
        "--save-directory",
        &saves,
    ]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!base.path.exists(), "check-config creates nothing");
    let shown = stdout(&output);
    let shown_saves = format!("save_directory = {}", toml_text(&saves));
    for expected in [
        "log_level = \"debug\"",
        &shown_saves,
        "tick_period_ms = 20",
        "rti_timeout_heart = 2.5",
        "rti_timeout_purge = 600",
        "tls_self_signed = true",
        "transport = \"ws\"\naddress = \"127.0.0.1:0\"",
        "transport = \"wss\"\naddress = \"[::1]:8443\"",
    ] {
        assert!(shown.contains(expected), "`{expected}` is missing in:\n{shown}");
    }
    assert!(!shown.contains("15164"), "the listeners of the file are replaced:\n{shown}");

    // The file can also be named with --config, and the password can come from the environment.
    let output = Command::new(BINARY)
        .args(["check-config", "--config", EXAMPLE_RID, "--authorization", "true", "--password-env"])
        .arg("MICRORTI_E2E_PASSWORD")
        .env("MICRORTI_E2E_PASSWORD", "hunter2")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains("enabled = true") && shown.contains("# password: set (not shown)"), "{shown}");
    assert!(!shown.contains("hunter2") && !stderr(&output).contains("hunter2"));
}

#[test]
fn check_config_explains_what_is_wrong() {
    let rid = |content: &str| TempFile::new("rid.toml", content);
    let zero_tick = rid("tick_period_ms = 0\n");
    let misspelt = rid("rti_timeout_hart = 10\n");
    let broken = rid("[[listener]\ntransport = \"tcp\"\n");
    let no_password = rid("[authorization]\nenabled = true\n");
    let unquoted = rid("log_level = info\n");
    let not_a_directory = rid("");
    let not_a_directory = not_a_directory.path.to_str().unwrap();
    let below_a_file = format!("{not_a_directory}/saves");
    let cases: Vec<(Vec<&str>, &str)> = vec![
        (vec!["check-config", "/nonexistent/microrti.toml"], "cannot read /nonexistent/microrti.toml"),
        (vec!["check-config", zero_tick.path.to_str().unwrap()], "invalid setting `tick_period_ms`"),
        (
            vec!["check-config", misspelt.path.to_str().unwrap()],
            "invalid setting `rti_timeout_hart`: unknown",
        ),
        (vec!["check-config", broken.path.to_str().unwrap()], "line 1"),
        (vec!["check-config", no_password.path.to_str().unwrap()], "password"),
        // TOML reads an unquoted `info` as a broken float: the message says what to write.
        (vec!["check-config", unquoted.path.to_str().unwrap()], "written in quotes: log_level = \"info\""),
        (vec!["check-config", "--listen", "tls://127.0.0.1:0"], "needs a certificate"),
        (vec!["check-config", "--listen", "udp://127.0.0.1:1"], "`udp` is not a transport"),
        (vec!["check-config", "--rti-timeout-purge", "0"], "invalid setting `rti_timeout_purge`"),
        (vec!["check-config", "--authorization", "true"], "password"),
        (vec!["check-config", "--log-level", "chatty"], "invalid setting `log_level`"),
        // The same checks guard the start of the RTI.
        (vec!["--listen", "tls://127.0.0.1:0"], "needs a certificate"),
        (vec!["run", "--max-message-size", "12"], "invalid setting `max_message_size`"),
        // A save directory that is a file is found by check-config, and before the start.
        (vec!["check-config", "--save-directory", not_a_directory], "invalid setting `save_directory`: "),
        (vec!["--listen", "tcp://127.0.0.1:0", "--save-directory", not_a_directory], "is not a directory"),
    ];
    for (arguments, expected) in cases {
        let output = microrti(&arguments);
        assert_eq!(output.status.code(), Some(2), "{arguments:?}: {}", stderr(&output));
        let message = stderr(&output);
        assert!(message.starts_with("microrti: "), "{arguments:?}: {message}");
        assert!(message.contains(expected), "{arguments:?}: `{expected}` is missing in: {message}");
        assert!(stdout(&output).is_empty(), "{arguments:?}");
    }
    // One that cannot be created is found by check-config, and stops the start before any listener
    // opens: the same message.
    let arguments = ["--listen", "tcp://127.0.0.1:0", "--save-directory", &below_a_file];
    let expected =
        format!("microrti: invalid setting `save_directory`: cannot create the directory {below_a_file}: ");
    for command in [&["check-config"][..], &[]] {
        let output = microrti(&[command, &arguments[..]].concat());
        assert_eq!(output.status.code(), Some(2), "{command:?}: {}", stderr(&output));
        assert!(stderr(&output).contains(&expected), "`{expected}` is missing in: {}", stderr(&output));
        assert!(stdout(&output).is_empty(), "{command:?}: no settings shown, no listener announced");
    }
}

/// `fom_urls` and `fom_url_directory`: `check-config` shows which modules named by URL are read, the
/// directory as given and as resolved, a relative one in a RID being relative to the file; a value that
/// cannot be used stops `check-config` and the start alike.
#[test]
fn check_config_shows_which_modules_named_by_url_are_read() {
    let sources = concat!(env!("CARGO_MANIFEST_DIR"), "/src");
    let output = microrti(&["check-config", "--fom-url-directory", sources]);
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains(&format!("\nfom_url_directory = {}\n", toml_text(sources))), "{shown}");
    let effective = format!(
        "\n# FOM modules and MIMs named by file: URL: only the regular files in {} are read\n",
        resolved(sources.as_ref())
    );
    assert!(shown.contains(&effective), "{shown}");
    assert!(!shown.contains("fom_urls"), "{shown}");

    let output = microrti(&["check-config", "--fom-urls", "none", "--fom-url-timeout", "2.5"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let shown = stdout(&output);
    assert!(shown.contains("\nfom_urls = \"none\"\nfom_url_timeout = 2.5\n"), "{shown}");
    assert!(!shown.contains("only the regular files in"), "{shown}");

    // Relative to the directory of the RID file.
    let rid = TempFile::new("urls.toml", "fom_url_directory = \".\"\n");
    let output = microrti(&["check-config", rid.path.to_str().unwrap()]);
    assert!(output.status.success(), "{}", stderr(&output));
    let effective = format!(
        "# FOM modules and MIMs named by file: URL: only the regular files in {} are read\n",
        resolved(rid.path.parent().unwrap())
    );
    assert!(stdout(&output).contains(&effective), "{}", stdout(&output));
    // The command line replaces the directory of the RID with a policy, and the reverse.
    let output = microrti(&["check-config", rid.path.to_str().unwrap(), "--fom-urls", "none"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("\nfom_urls = \"none\"\n"), "{}", stdout(&output));
    assert!(!stdout(&output).contains("fom_url_directory"), "{}", stdout(&output));
    // An empty value in a RID would offer the directory of the file: refused, by check-config and the
    // start alike.
    let empty = TempFile::new(
        "empty-urls.toml",
        "fom_url_directory = \"\"\n[[listener]]\ntransport = \"tcp\"\naddress = \"127.0.0.1:0\"\n",
    );
    for command in [&["check-config"][..], &[]] {
        let output = microrti(&[command, &["--config", empty.path.to_str().unwrap()][..]].concat());
        let message = stderr(&output);
        assert_eq!(output.status.code(), Some(2), "{command:?}: {message}");
        assert!(message.contains("invalid setting `fom_url_directory`: the value is empty"), "{message}");
        assert!(stdout(&output).is_empty(), "{command:?}: no settings shown, no listener announced");
    }
    // Values that cannot be used.
    for (arguments, expected) in [
        (&["--fom-urls", "some"][..], "invalid setting `fom_urls`: `some` is not accepted"),
        (&["--fom-url-timeout", "0"][..], "invalid setting `fom_url_timeout`: 0 is not a time"),
        (&["--fom-url-root-certificates", "/nonexistent/ca.pem"][..], "cannot read /nonexistent/ca.pem"),
    ] {
        let arguments = [&["--listen", "tcp://127.0.0.1:0"][..], arguments].concat();
        for command in [&["check-config"][..], &[]] {
            let output = microrti(&[command, &arguments[..]].concat());
            let message = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{command:?} {arguments:?}: {message}");
            assert!(message.contains(expected), "`{expected}` is missing in: {message}");
            assert!(stdout(&output).is_empty(), "{command:?}: no settings shown, no listener announced");
        }
    }
    // The two options exclude each other on the command line.
    let output = microrti(&["check-config", "--fom-urls", "none", "--fom-url-directory", sources]);
    assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    assert!(stderr(&output).contains("cannot be used with"), "{}", stderr(&output));

    let missing = format!("{sources}/no-such-directory");
    let file = format!("{sources}/main.rs");
    for (directory, expected) in [
        (&missing, "is not a directory the RTI can use: "),
        (&file, "is not a directory the RTI can use: not a directory"),
    ] {
        let arguments = ["--listen", "tcp://127.0.0.1:0", "--fom-url-directory", directory];
        for command in [&["check-config"][..], &[]] {
            let output = microrti(&[command, &arguments[..]].concat());
            let message = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{command:?} {directory}: {message}");
            let expected = format!("microrti: invalid setting `fom_url_directory`: {directory} {expected}");
            assert!(message.contains(&expected), "`{expected}` is missing in: {message}");
            assert!(stdout(&output).is_empty(), "{command:?}: no settings shown, no listener announced");
        }
    }
}

/// A save directory in which the RTI cannot write: `check-config` says so, as the start does.
#[cfg(unix)]
#[test]
fn check_config_refuses_a_save_directory_without_write_permission() {
    use std::os::unix::fs::PermissionsExt;

    /// A directory without write permission, removed on drop.
    struct ReadOnly(std::path::PathBuf);

    impl Drop for ReadOnly {
        fn drop(&mut self) {
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let base = TempFile::new("read-only", "");
    std::fs::remove_file(&base.path).unwrap();
    std::fs::create_dir(&base.path).unwrap();
    let read_only = ReadOnly(base.path.clone());
    std::fs::set_permissions(&read_only.0, std::fs::Permissions::from_mode(0o555)).unwrap();
    if std::fs::write(read_only.0.join("probe"), "").is_ok() {
        eprintln!("skipped: this user writes in a directory without write permission (root)");
        return;
    }
    let shown = read_only.0.display().to_string();
    let below = read_only.0.join("saves").display().to_string();
    let cases = [
        (&shown, format!("cannot write in the directory {shown}: ")),
        (&below, format!("cannot create the directory {below}: ")),
    ];
    for (directory, expected) in cases {
        let arguments = ["--listen", "tcp://127.0.0.1:0", "--save-directory", directory];
        for command in [&["check-config"][..], &[]] {
            let output = microrti(&[command, &arguments[..]].concat());
            let message = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{command:?} {directory}: {message}");
            let expected = format!("microrti: invalid setting `save_directory`: {expected}");
            assert!(message.contains(&expected), "{command:?}: `{expected}` is missing in: {message}");
            assert!(stdout(&output).is_empty(), "{command:?} {directory}");
        }
    }
    // check-config names the directory that refuses the new one.
    let output = microrti(&["check-config", "--save-directory", &below]);
    assert!(stderr(&output).contains(&format!(": cannot write in {shown}: ")), "{}", stderr(&output));
    assert!(!std::path::Path::new(&below).exists(), "check-config creates nothing");
}

/// A PEM file of the TLS test material of `microrti-fedpro` (LibreSSL 3.3.6 output, see its
/// `tests/tls_keys.rs`).
fn tls_data(name: &str) -> String {
    format!("{}/../microrti-fedpro/tests/data/tls/{name}", env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn check_config_names_tls_material_that_tls_cannot_use() {
    let cases = [
        // LibreSSL's `openssl req -newkey ec -pkeyopt ec_paramgen_curve:P-256`: explicit curve parameters.
        (
            "ec-explicit-cert.pem",
            "ec-explicit-key.pem",
            "invalid setting `tls_private_key`",
            "explicit parameters",
        ),
        (
            "ec-explicit-cert.pem",
            "rsa-pkcs1-key.pem",
            "invalid setting `tls_certificate_chain`",
            "ec_param_enc:named_curve",
        ),
        // LibreSSL's `openssl req -x509` without an extension: X.509 version 1.
        (
            "rsa-v1-cert.pem",
            "rsa-pkcs1-key.pem",
            "invalid setting `tls_certificate_chain`",
            "X.509 version 1",
        ),
        (
            "rsa-cert.pem",
            "rsa-pkcs1-encrypted-key.pem",
            "invalid setting `tls_private_key`",
            "the key is encrypted",
        ),
        (
            "rsa-cert.pem",
            "rsa-pkcs8-encrypted-key.pem",
            "invalid setting `tls_private_key`",
            "the key is encrypted",
        ),
        ("rsa-cert.pem", "ec-sec1-key.pem", "invalid setting `tls_certificate_chain`", "do not fit"),
    ];
    for (certificate, key, setting, expected) in cases {
        let (certificate, key) = (tls_data(certificate), tls_data(key));
        let arguments = ["--listen", "tls://127.0.0.1:0", "--tls-cert", &certificate, "--tls-key", &key];
        // `check-config`, then the start of the RTI.
        for command in [&["check-config"][..], &[]] {
            let output = microrti(&[command, &arguments[..]].concat());
            let message = stderr(&output);
            assert_eq!(output.status.code(), Some(2), "{key}: {message}");
            assert!(message.contains(setting) && message.contains(expected), "{key}: {message}");
        }
    }
    // The formats that work pass the check: PKCS#1, PKCS#8, SEC1 behind an EC PARAMETERS block.
    for (certificate, key) in [
        ("rsa-cert.pem", "rsa-pkcs1-key.pem"),
        ("rsa-cert.pem", "rsa-pkcs8-key.pem"),
        ("ec-sec1-cert.pem", "ec-sec1-key.pem"),
    ] {
        let (certificate, key) = (tls_data(certificate), tls_data(key));
        let output = microrti(&[
            "check-config",
            "--listen",
            "tls://127.0.0.1:0",
            "--tls-cert",
            &certificate,
            "--tls-key",
            &key,
        ]);
        assert!(output.status.success(), "{key}: {}", stderr(&output));
    }
}

#[test]
fn help_and_version() {
    let version = microrti(&["--version"]);
    assert!(version.status.success());
    assert_eq!(stdout(&version).trim(), format!("microrti {}", env!("CARGO_PKG_VERSION")));

    let help = microrti(&["--help"]);
    assert!(help.status.success());
    let text = stdout(&help);
    for expected in [
        "check-config",
        "--config <FILE>",
        "--listen",
        "--tls-cert",
        "--tls-key",
        "--tls-self-signed",
        "--rti-timeout-heart <SECONDS>",
        "--rti-timeout-purge <SECONDS>",
        "RTI_TIMEOUT_HEART",
        "--max-message-size",
        "--tick-period-ms",
        "--save-directory <DIRECTORY>",
        "--authorization",
        "--password-env",
        "--password-file",
        "--log-level",
        "microrti.example.toml",
        "15164",
        "Examples:",
    ] {
        assert!(text.contains(expected), "`{expected}` is missing in the help:\n{text}");
    }
    let unknown = microrti(&["--no-such-option"]);
    assert_eq!(unknown.status.code(), Some(2));
}

/// The environment variables the binary reads are listed together, in the short help and the long one: the
/// directory of the generated admin token is not left to the end of the text of `--admin-listen`.
#[test]
fn the_help_lists_the_environment_variables() {
    for option in ["--help", "-h"] {
        let help = microrti(&[option]);
        assert!(help.status.success());
        let text = stdout(&help);
        let Some((_, environment)) = text.split_once("\nEnvironment:\n") else {
            panic!("no Environment section in the help of {option}:\n{text}");
        };
        let named: Vec<&str> = environment
            .lines()
            .take_while(|line| line.starts_with("  "))
            .filter_map(|line| line.split_whitespace().next())
            .filter(|word| word.chars().all(|c| c.is_ascii_uppercase() || c == '_'))
            .collect();
        assert_eq!(named, ["MICRORTI_CONFIG", "MICRORTI_TOKEN_DIRECTORY", "RUST_LOG"], "{option}:\n{text}");
    }
}

#[cfg(unix)]
mod child_process {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::{Child, Command, ExitStatus, Stdio};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::{Duration, Instant};

    use microrti_client::{Callback, ExceptionKind, FomModule, ResignAction, ServiceGroup};

    use super::BINARY;
    use crate::common::{
        Connect, Federate, TempFile, TestCertificate, WAIT, basic_scenario, round_trip, wait_until,
    };

    /// Kills the child if the test ends before the child does.
    struct Running(Child);

    impl Running {
        /// Waits for the child to exit, at most [`WAIT`].
        fn wait(&mut self) -> ExitStatus {
            let deadline = Instant::now() + WAIT;
            loop {
                if let Some(status) = self.0.try_wait().expect("wait for the child") {
                    return status;
                }
                assert!(Instant::now() < deadline, "the microrti process did not exit");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Running {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    fn the_binary_serves_federates_and_stops_cleanly_on_sigterm() {
        let child = Command::new(BINARY)
            .args(["--listen", "tcp://127.0.0.1:0", "--listen", "wss://127.0.0.1:0", "--tls-self-signed"])
            .args(["--log-level", "info"])
            .env_remove("MICRORTI_CONFIG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the microrti binary");
        let mut child = Running(child);

        // The addresses come on the standard output, one line per listener.
        let (lines, announced) = mpsc::channel();
        let out = child.0.stdout.take().expect("stdout of the child");
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if lines.send(line).is_err() {
                    break;
                }
            }
        });
        let mut log = child.0.stderr.take().expect("stderr of the child");
        let log = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = log.read_to_string(&mut text);
            text
        });
        let mut addresses = Vec::new();
        while addresses.len() < 2 {
            let line = announced.recv_timeout(WAIT).expect("the listeners are announced");
            let address =
                line.strip_prefix("listening on ").unwrap_or_else(|| panic!("unexpected line: {line}"));
            addresses.push(address.to_owned());
        }
        assert!(
            addresses[0].starts_with("tcp://127.0.0.1:") && !addresses[0].ends_with(":0"),
            "{addresses:?}"
        );
        assert!(addresses[1].starts_with("wss://127.0.0.1:"), "{addresses:?}");

        // A federate over each listener; the second one is still connected when the RTI is stopped.
        let first = Federate::connect(&addresses[0]);
        basic_scenario(&first);
        first.disconnect();
        let second = Connect::to(&addresses[1])
            .setting("FED_INT_RECONNECT", 0.02)
            .setting("FED_TIMEOUT_RECONNECT", 0.3)
            .connect()
            .unwrap();
        basic_scenario(&second);

        let pid = child.0.id().to_string();
        let killed = Command::new("kill").args(["-TERM", &pid]).status().expect("send SIGTERM");
        assert!(killed.success());
        let status = child.wait();
        assert!(status.success(), "exit status after SIGTERM: {status}");
        second.wait_for("Connection Lost", |callback| matches!(callback, Callback::ConnectionLost { .. }));

        let log = log.join().expect("log reader");
        for expected in [
            "microrti starting",
            "RTI listening",
            "session opened",
            "federate connected",
            "federate disconnected",
            "session closed by the federate",
            "shutdown requested",
            "SIGTERM",
            "session lost",
            "microrti stopped",
        ] {
            assert!(log.contains(expected), "`{expected}` is missing in the log:\n{log}");
        }
        assert!(!log.contains('\u{1b}'), "no colour codes when the log is not a terminal");
    }

    /// Starts the binary on a loopback TCP port with the given extra arguments, the standard error stream
    /// on a pipe that the caller may leave unread; returns the child and the RTI address it announced.
    fn start(arguments: &[&str]) -> (Running, String) {
        let (child, mut addresses) = start_listening(arguments);
        (child, addresses.remove(0))
    }

    /// [`start`] for several listeners: the loopback TCP one first, then those `arguments` add with
    /// `--listen`, in that order.
    fn start_listening(arguments: &[&str]) -> (Running, Vec<String>) {
        start_listening_with(arguments, &[])
    }

    /// [`start_listening`] with these environment variables set.
    fn start_listening_with(arguments: &[&str], environment: &[(&str, &str)]) -> (Running, Vec<String>) {
        let listeners = 1 + arguments.iter().filter(|argument| **argument == "--listen").count();
        let child = Command::new(BINARY)
            .args(["--listen", "tcp://127.0.0.1:0"])
            .args(arguments)
            .envs(environment.iter().copied())
            .env_remove("MICRORTI_CONFIG")
            .env_remove("RUST_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the microrti binary");
        let mut child = Running(child);
        let out = child.0.stdout.take().expect("stdout of the child");
        let (lines, announced) = mpsc::channel();
        std::thread::spawn(move || {
            // Read to the end: the standard output stays open and drained until the child ends.
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                let _ = lines.send(line);
            }
        });
        let addresses = (0..listeners)
            .map(|_| {
                let line = announced.recv_timeout(WAIT).expect("the listeners are announced");
                let address =
                    line.strip_prefix("listening on ").unwrap_or_else(|| panic!("unexpected: {line}"));
                address.to_owned()
            })
            .collect();
        (child, addresses)
    }

    /// The log of the child as it comes, read by a thread of its own.
    struct Followed(Arc<Mutex<String>>);

    impl Followed {
        fn start(child: &mut Running) -> Followed {
            let log = Arc::new(Mutex::new(String::new()));
            let stderr = child.0.stderr.take().expect("stderr of the child");
            let text = Arc::clone(&log);
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    let mut text = text.lock().unwrap();
                    text.push_str(&line);
                    text.push('\n');
                }
            });
            Followed(log)
        }

        /// Waits for a line that contains every one of `words` and returns it; panics after [`WAIT`].
        fn line_with(&self, words: &[&str]) -> String {
            let found = || {
                let text = self.0.lock().unwrap();
                text.lines().find(|line| words.iter().all(|word| line.contains(word))).map(str::to_owned)
            };
            wait_until(&format!("a log line with {words:?}"), || found().is_some());
            found().unwrap_or_default()
        }

        fn text(&self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    /// Stops the child with SIGTERM and returns its whole log, read only from now on.
    fn stop_and_read_log(mut child: Running) -> String {
        let mut log = child.0.stderr.take().expect("stderr of the child");
        let reader = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = log.read_to_string(&mut text);
            text
        });
        let pid = child.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().expect("send SIGTERM").success());
        let status = child.wait();
        assert!(status.success(), "exit status after SIGTERM: {status}");
        reader.join().expect("log reader")
    }

    /// What federates name is in the log, but it commands neither the terminal that shows the log (an
    /// escape sequence, 8-bit ones included) nor its reader (a line end, then a line of its own; text
    /// that is shown from right to left).
    #[test]
    fn the_log_shows_the_control_characters_of_federates_without_obeying_them() {
        let (child, address) = start(&["--log-level", "debug"]);
        let hostile = |name: &str| {
            format!(
                "{name}\u{1b}]0;owned\u{7}\u{1b}[2J\u{9b}31m\r\nFORGED  INFO {name}\t\u{202e}\u{2028}\u{8}"
            )
        };
        let (federation, federate) = (hostile("Lunch"), hostile("Waiter"));
        let waiter = Federate::connect(&address);
        let fom =
            FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        waiter.rti.create_federation_execution(&federation, &fom).unwrap();
        waiter.rti.join_federation_execution_with_name(&federate, &hostile("Type"), &federation).unwrap();
        // A call that fails, whose exception quotes the name, and a FOM module that is not a path.
        assert!(waiter.rti.create_federation_execution(&federation, &fom).is_err());
        let url = format!("file:///{}", hostile("module"));
        assert!(waiter.rti.create_federation_execution(&hostile("Dinner"), &FomModule::url(&url)).is_err());
        waiter.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        waiter.rti.destroy_federation_execution(&federation).unwrap();
        waiter.disconnect();
        let log = stop_and_read_log(child);
        for name in ["Lunch", "Waiter", "Type"] {
            assert!(log.contains(name), "{name} is missing in:\n{log}");
        }
        for line in log.split('\n') {
            let control = line.chars().find(|c| c.is_control() || matches!(c, '\u{202e}' | '\u{2028}'));
            assert_eq!(control, None, "{line:?}");
            assert!(!line.starts_with("FORGED"), "{line:?}");
        }
    }

    /// The standard sets no limit to a name; a line of the log has one, whatever the names it shows.
    #[test]
    fn the_log_shows_names_of_any_length_in_lines_of_bounded_length() {
        let (child, address) = start(&["--log-level", "debug"]);
        let long = |name: &str| format!("{name}{}", "é".repeat(100_000));
        let (federation, federate) = (long("Lunch"), long("Waiter"));
        let waiter = Federate::connect(&address);
        let fom =
            FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        waiter.rti.create_federation_execution(&federation, &fom).unwrap();
        waiter.rti.join_federation_execution_with_name(&federate, &long("Type"), &federation).unwrap();
        assert!(waiter.rti.create_federation_execution(&federation, &fom).is_err());
        waiter.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        waiter.rti.destroy_federation_execution(&federation).unwrap();
        waiter.disconnect();
        let log = stop_and_read_log(child);
        let named: Vec<&str> = log.lines().filter(|line| line.contains("Lunchéé")).collect();
        assert!(named.len() >= 3, "{log}");
        for line in log.lines() {
            assert!(line.len() < 8 * 1024, "{} octets: {}", line.len(), &line[..200]);
        }
        assert!(named.iter().all(|line| line.contains("é…")), "{named:?}");
    }

    #[test]
    fn a_standard_error_stream_nobody_reads_does_not_stop_the_rti() {
        // One debug line per refused call: far more than a pipe holds (64 KiB on Linux and macOS) plus
        // what the log thread buffers.
        const CALLS: usize = 8000;
        const PROGRESS: usize = 500;
        let (child, address) = start(&["--log-level", "debug"]);
        // Nobody reads the log until the federates are done.
        let federate = Federate::connect(&address);
        let (progress, done) = mpsc::channel();
        std::thread::spawn(move || {
            for call in 1..=CALLS {
                round_trip(&federate.rti, ServiceGroup::SupportServices);
                if call % PROGRESS == 0 && progress.send(call).is_err() {
                    return;
                }
            }
            federate.disconnect();
        });
        let mut answered = 0;
        while answered < CALLS {
            answered = done.recv_timeout(WAIT).unwrap_or_else(|_| {
                panic!("the RTI stopped answering after {answered} calls while its log was not read")
            });
        }
        // Federates still come and go.
        let late = Federate::connect(&address);
        basic_scenario(&late);
        late.disconnect();

        let log = stop_and_read_log(child);
        assert!(log.contains("microrti stopped"), "the log goes on once it is read:\n{log}");
        let lost = log
            .lines()
            .find(|line| line.contains("log lines were dropped"))
            .and_then(|line| line.rsplit_once("lost=")?.1.trim().parse::<u64>().ok())
            .unwrap_or_else(|| panic!("no count of the dropped lines in the log:\n{log}"));
        assert!(lost > 0 && lost < CALLS as u64, "lost={lost}");
    }

    #[test]
    fn a_log_that_keeps_up_loses_nothing() {
        let (child, address) = start(&["--log-level", "debug"]);
        let federate = Federate::connect(&address);
        basic_scenario(&federate);
        federate.disconnect();
        let log = stop_and_read_log(child);
        assert!(log.contains("microrti stopped"), "{log}");
        assert!(!log.contains("log lines were dropped"), "{log}");
        // Without --save-directory the RTI says once that saves do not survive it.
        assert_eq!(log.matches("federation saves are kept in memory and lost when the RTI stops").count(), 1);
        assert!(log.contains("set save_directory to keep them in files"), "{log}");
    }

    /// The saves of the federation execution `Persist` by two federates of the types `Cook` and
    /// `Guest`; `None` when the restore is refused, else the names of the saved federates that the two
    /// take over.
    fn restore_persist(address: &str, label: &str) -> Option<Vec<String>> {
        let federates = [("C", "Cook"), ("D", "Guest")].map(|(name, federate_type)| {
            let federate = Federate::connect(address);
            let _ = federate.rti.create_federation_execution("Persist", &restaurant());
            federate.rti.join_federation_execution_with_name(name, federate_type, "Persist").unwrap();
            federate
        });
        federates[1].rti.request_federation_restore(label).unwrap();
        let confirmation = federates[1].wait_for("the confirmation", |callback| {
            matches!(
                callback,
                Callback::RequestFederationRestoreSucceeded { .. }
                    | Callback::RequestFederationRestoreFailed { .. }
            )
        });
        let restored =
            matches!(confirmation, Callback::RequestFederationRestoreSucceeded { .. }).then(|| {
                let names: Vec<String> = federates
                    .iter()
                    .map(|federate| {
                        let Callback::InitiateFederateRestore { federate_name, .. } = federate
                            .wait_for("the instruction to restore", |callback| {
                                matches!(callback, Callback::InitiateFederateRestore { .. })
                            })
                        else {
                            unreachable!()
                        };
                        federate.rti.federate_restore_complete().unwrap();
                        federate_name
                    })
                    .collect();
                for federate in &federates {
                    federate.wait_for("the end of the restore", |callback| {
                        matches!(callback, Callback::FederationRestored)
                    });
                }
                names
            });
        for federate in federates {
            federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
            let _ = federate.rti.destroy_federation_execution("Persist");
            federate.disconnect();
        }
        restored
    }

    fn restaurant() -> FomModule {
        FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"))
    }

    #[test]
    fn federation_saves_outlive_the_process_of_the_rti() {
        let directory = std::env::temp_dir().join(format!("microrti-binary-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let saves = directory.join("saves");
        let saves_text = saves.display().to_string();

        // A save, then the RTI stops.
        let (child, address) = start(&["--save-directory", &saves_text, "--log-level", "info"]);
        let federates = [("A", "Cook"), ("B", "Guest")].map(|(name, federate_type)| {
            let federate = Federate::connect(&address);
            let _ = federate.rti.create_federation_execution("Persist", &restaurant());
            federate.rti.join_federation_execution_with_name(name, federate_type, "Persist").unwrap();
            federate
        });
        federates[0].rti.request_federation_save("S").unwrap();
        for federate in &federates {
            federate.wait_for("the instruction to save", |callback| {
                matches!(callback, Callback::InitiateFederateSave { .. })
            });
            federate.rti.federate_save_begun().unwrap();
            federate.rti.federate_save_complete().unwrap();
        }
        for federate in &federates {
            federate
                .wait_for("the end of the save", |callback| matches!(callback, Callback::FederationSaved));
        }
        for federate in federates {
            federate.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
            let _ = federate.rti.destroy_federation_execution("Persist");
            federate.disconnect();
        }
        let log = stop_and_read_log(child);
        assert!(log.contains("federation saves are written to files"), "{log}");
        assert!(!log.contains("kept in memory"), "{log}");
        let written = log.lines().find(|line| line.contains("federation save written")).unwrap_or_default();
        assert!(written.contains("federation=Persist") && written.contains("label=S"), "{log}");
        let files: Vec<_> = std::fs::read_dir(&saves).unwrap().map_while(Result::ok).collect();
        assert_eq!(files.len(), 1, "{files:?}");

        // Another process with the same directory restores it; one without the option cannot.
        let (child, address) = start(&["--save-directory", &saves_text, "--log-level", "info"]);
        assert_eq!(restore_persist(&address, "S"), Some(vec!["A".to_owned(), "B".to_owned()]));
        assert_eq!(restore_persist(&address, "unknown"), None);
        // A damaged file is refused, and the log says why (no callback does): the file cut short, then
        // one byte changed in place, in the name of a saved federate, which decodes as well as the
        // original: the checksum that ends the file (snapshot format 8) tells it.
        let file = files[0].path();
        let bytes = std::fs::read(&file).unwrap();
        std::fs::write(&file, &bytes[..bytes.len() / 2]).unwrap();
        assert_eq!(restore_persist(&address, "S"), None);
        let census = b"\x01A\x04Cook";
        let at = bytes.windows(census.len()).position(|window| window == census).expect("the census");
        let mut renamed = bytes.clone();
        renamed[at + 1] = b'Z';
        std::fs::write(&file, &renamed).unwrap();
        assert_eq!(restore_persist(&address, "S"), None);
        std::fs::write(&file, &bytes).unwrap();
        assert_eq!(restore_persist(&address, "S"), Some(vec!["A".to_owned(), "B".to_owned()]));
        let log = stop_and_read_log(child);
        assert!(
            log.lines().any(|line| line.contains("federation save read") && line.contains("label=S")),
            "{log}"
        );
        let failed = |label: &str| -> Vec<&str> {
            log.lines()
                .filter(|line| line.contains("federation restore failed") && line.contains(label))
                .collect()
        };
        let unknown = failed("label=unknown");
        let damaged = failed("label=S");
        assert_eq!((unknown.len(), damaged.len()), (1, 2), "{log}");
        let checksum = "reason=not a readable snapshot: the checksum does not match the content, the snapshot \
                        is damaged (CRC-32 ";
        for (line, reason) in [
            (unknown[0], "reason=federation execution 'Persist' has no save labelled 'unknown'"),
            (damaged[0], checksum),
            (damaged[1], checksum),
        ] {
            for field in [" WARN ", "federation=Persist", "federate=D ", reason] {
                assert!(line.contains(field), "`{field}` is missing in: {line}");
            }
        }
        assert_eq!(log.matches("federation restore failed").count(), 3, "{log}");
        let (child, address) = start(&[]);
        assert_eq!(restore_persist(&address, "S"), None);
        drop(child);
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// The start says once which modules named by URL the RTI reads, and the RTI does so: every one by
    /// default, none, or the files of a directory.
    #[test]
    fn the_start_says_once_which_modules_named_by_url_are_read() {
        let restaurant = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
        let url = format!("file://{}", std::fs::canonicalize(restaurant).unwrap().display());
        let lines_of = |log: &str| -> Vec<String> {
            // The lines of the start, not those of each call that reads.
            let start = |line: &&str| line.contains("named by") && !line.contains("reading the FOM modules");
            log.lines().filter(start).map(str::to_owned).collect()
        };

        let (child, address) = start(&[]);
        let federate = Federate::connect(&address);
        federate.rti.create_federation_execution("Url", &FomModule::url(&url)).unwrap();
        federate.rti.destroy_federation_execution("Url").unwrap();
        federate.disconnect();
        let lines = lines_of(&stop_and_read_log(child));
        assert_eq!(lines.len(), 1, "{lines:?}");
        let expected =
            ["INFO", "named by file:, http: or https: URL are read wherever they are", "timeout=30s"];
        assert!(expected.iter().all(|word| lines[0].contains(word)), "{}", lines[0]);

        let (child, address) = start(&["--fom-urls", "none"]);
        let federate = Federate::connect(&address);
        let error = federate.rti.create_federation_execution("Url", &FomModule::url(&url)).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM, "{error}");
        federate.disconnect();
        let lines = lines_of(&stop_and_read_log(child));
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].contains("INFO") && lines[0].contains("named by URL are refused"), "{}", lines[0]);

        let foms = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom");
        let resolved = std::fs::canonicalize(foms).unwrap();
        let (child, address) = start(&["--fom-url-directory", foms]);
        let federate = Federate::connect(&address);
        let module = FomModule::url("file:RestaurantFOMmodule-2025.xml");
        federate.rti.create_federation_execution("Url", &module).unwrap();
        federate.rti.destroy_federation_execution("Url").unwrap();
        federate.disconnect();
        let lines = lines_of(&stop_and_read_log(child));
        assert_eq!(lines.len(), 1, "{lines:?}");
        let expected =
            ["INFO", "are read from this directory only", &format!("directory={}", resolved.display())];
        assert!(expected.iter().all(|word| lines[0].contains(word)), "{}", lines[0]);
    }

    /// A web server that answers every request with the Restaurant module, or 404 for `/missing.xml`.
    fn serve_modules() -> std::net::SocketAddr {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let restaurant = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml");
        std::thread::spawn(move || {
            for mut stream in listener.incoming().map_while(Result::ok) {
                let mut head = Vec::new();
                let mut byte = [0_u8; 1];
                while !head.ends_with(b"\r\n\r\n") && stream.read(&mut byte).is_ok_and(|read| read == 1) {
                    head.push(byte[0]);
                }
                let body = if String::from_utf8_lossy(&head).contains("/missing.xml") {
                    None
                } else {
                    Some(std::fs::read(restaurant).unwrap())
                };
                let _ = match body {
                    Some(body) => write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
                        .and_then(|()| stream.write_all(&body)),
                    None => write!(stream, "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
                };
            }
        });
        address
    }

    /// The proxy settings of the environment are not followed: the RTI asks the server of a module
    /// directly. A listener stands for the proxy and counts the connections it gets. The URLs a call
    /// reads are logged at `info`, without their credentials.
    #[test]
    fn the_proxy_settings_of_the_environment_are_not_followed() {
        let proxy = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy_url = format!("http://{}", proxy.local_addr().unwrap());
        let proxied = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&proxied);
        std::thread::spawn(move || {
            for connection in proxy.incoming().map_while(Result::ok) {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                drop(connection);
            }
        });
        let web = serve_modules();
        let names = ["http_proxy", "HTTP_PROXY", "https_proxy", "HTTPS_PROXY", "all_proxy", "ALL_PROXY"];
        let environment: Vec<(&str, &str)> = names.iter().map(|name| (*name, proxy_url.as_str())).collect();
        let (child, mut addresses) = start_listening_with(
            &["--log-level", "info"],
            &[&environment[..], &[("NO_PROXY", ""), ("no_proxy", "")]].concat(),
        );
        let federate = Federate::connect(&addresses.remove(0));
        let module = FomModule::url(format!("http://{web}/Restaurant.xml"));
        federate.rti.create_federation_execution("Direct", &module).expect("read directly");
        federate.rti.destroy_federation_execution("Direct").unwrap();
        let with_credentials = format!("http://user:SECRET-PASS@{web}/missing.xml");
        let error = federate
            .rti
            .create_federation_execution("Missing", &FomModule::url(with_credentials))
            .unwrap_err();
        assert_eq!(error.kind, ExceptionKind::CouldNotOpenFOM, "{error}");
        // A hundred URLs: the line gives their number and the first of those the RTI looks at, as many as
        // a field of the log holds; never all of them.
        let many: Vec<FomModule> =
            (0..100).map(|n| FomModule::url(format!("http://127.0.0.1:1/m{n}.xml"))).collect();
        federate.rti.create_federation_execution_with_modules("Many", &many).unwrap_err();
        federate.disconnect();
        let log = stop_and_read_log(child);
        assert_eq!(proxied.load(std::sync::atomic::Ordering::SeqCst), 0, "a connection went to the proxy");
        let reading: Vec<&str> =
            log.lines().filter(|line| line.contains("reading the FOM modules named by URL")).collect();
        assert_eq!(reading.len(), 3, "{log}");
        assert!(reading[0].contains(" INFO ") && reading[0].contains("/Restaurant.xml"), "{}", reading[0]);
        assert!(reading[0].contains("count=1 "), "{}", reading[0]);
        assert!(reading[1].contains(&format!("http://***@{web}/missing.xml")), "{}", reading[1]);
        assert!(reading[2].contains("count=100 ") && reading[2].contains("/m0.xml"), "{}", reading[2]);
        assert!(reading[2].ends_with("…") && reading[2].len() < 1500, "{}", reading[2]);
        assert!(!reading[2].contains("/m64.xml"), "{}", reading[2]);
        assert!(!log.contains("SECRET-PASS"), "{log}");
    }

    #[test]
    fn the_log_names_a_federate_by_its_federate_name_and_its_type() {
        let (child, address) = start(&["--log-level", "info"]);
        let chef = Federate::connect(&address);
        let fom =
            FomModule::file(concat!(env!("CARGO_MANIFEST_DIR"), "/../../fom/RestaurantFOMmodule-2025.xml"));
        chef.rti.create_federation_execution("Lunch", &fom).unwrap();
        chef.rti.join_federation_execution_with_name("Chef", "Cook", "Lunch").unwrap();
        // Without a federate name the RTI chooses one (4.11): that one is logged, not the type.
        let monitor = Federate::connect(&address);
        let joined = monitor.rti.join_federation_execution("Monitor", "Lunch").unwrap();
        let given = monitor.rti.get_federate_name(&joined.federate_handle).unwrap();
        assert!(!given.is_empty() && given != "Monitor", "{given}");
        monitor.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        monitor.disconnect();
        chef.rti.resign_federation_execution(ResignAction::NoAction).unwrap();
        chef.disconnect();

        let log = stop_and_read_log(child);
        let has_line = |words: &[&str]| log.lines().any(|line| words.iter().all(|word| line.contains(word)));
        let monitor_fields = [format!("federate={given} "), "federate_type=Monitor".to_owned()];
        for event in ["federate joined", "federate resigned"] {
            let mut words = vec![event];
            words.extend(monitor_fields.iter().map(String::as_str));
            assert!(has_line(&words), "no `{event}` line for {given}:\n{log}");
        }
        assert!(has_line(&["federate joined", "federate=Chef ", "federate_type=Cook"]), "{log}");
        assert!(has_line(&["federate resigned", "federate=Chef ", "federate_type=Cook"]), "{log}");
        assert!(!has_line(&["federate=Monitor"]), "the type is not a name:\n{log}");
    }

    /// A TLS record that holds the alert `user_canceled` at the level `warning`, in plain text as an alert
    /// before the handshake is.
    const USER_CANCELED_ALERT: [u8; 7] = [21, 3, 3, 0, 2, 1, 90];

    #[test]
    fn refused_credentials_and_failed_tls_handshakes_are_logged_with_the_peer() {
        let password = TempFile::new("password", "secret\n");
        let (mut child, addresses) = start_listening(&[
            "--listen",
            "tls://127.0.0.1:0",
            "--tls-self-signed",
            "--authorization",
            "true",
            "--password-file",
            &password.path_text(),
            "--log-level",
            "debug",
        ]);
        let log = Followed::start(&mut child);
        let (tcp, tls) = (&addresses[0], &addresses[1]);

        // Connect refused by the authorization service (4.1.7, 4.2.5): a warning with the peer.
        for (federate, details) in [
            (Connect::to(tcp).password("guess"), "wrong password"),
            (Connect::to(tcp), "requires credentials"),
        ] {
            let refused = federate.connect().err().expect("refused");
            assert_eq!(refused.kind, ExceptionKind::Unauthorized, "{refused}");
            let line = log.line_with(&["authorization refused", details]);
            for field in [" WARN ", "peer=127.0.0.1:", "service=\"Connect\"", "exception=Unauthorized"] {
                assert!(line.contains(field), "`{field}` is missing in: {line}");
            }
        }
        Connect::to(tcp).password("secret").connect().unwrap().disconnect();

        // A port scan opens a connection to the TLS listener and closes it: a debug line only.
        let tls_addr = tls.strip_prefix("tls://").unwrap();
        let scan = TcpStream::connect(tls_addr).unwrap();
        let scan_peer = format!("peer={} ", scan.local_addr().unwrap());
        drop(scan);
        let scanned = log.line_with(&[&scan_peer]);
        assert!(scanned.contains("DEBUG ") && !scanned.contains("TLS handshake failed"), "{scanned}");

        // A federate that does not speak TLS: reported, with its address.
        let mut plain = TcpStream::connect(tls_addr).unwrap();
        let plain_peer = format!("peer={} ", plain.local_addr().unwrap());
        plain.write_all(&[0; 24]).unwrap();
        let failed = log.line_with(&["TLS handshake failed", &plain_peer]);
        assert!(failed.contains(" INFO ") && failed.contains("transport=tls"), "{failed}");
        drop(plain);
        // Its next attempts, and those of a Federate Protocol client that retries the start of its
        // session over plain TCP (Figure 27, INIT-1), are told once: debug lines.
        let mut again = TcpStream::connect(tls_addr).unwrap();
        let again_peer = format!("peer={} ", again.local_addr().unwrap());
        again.write_all(&[0; 24]).unwrap();
        let repeated = log.line_with(&["TLS handshake failed", &again_peer]);
        assert!(repeated.contains("DEBUG ") && repeated.contains("repeated=true"), "{repeated}");
        drop(again);
        let plain_client =
            Connect::to(&format!("tcp://{tls_addr}")).setting("FED_TIMEOUT_CONNECT", 5).connect();
        assert_eq!(
            plain_client.err().expect("no session over plain TCP").kind,
            ExceptionKind::ConnectionFailed
        );

        // A federate that does not trust the certificate of the RTI.
        let stranger = TestCertificate::generate().trust_anchor_file();
        let distrust = Connect::to(tls)
            .setting("TLS_TRUST_ANCHORS", stranger.path_text())
            .setting("FED_TIMEOUT_CONNECT", 5)
            .connect()
            .err()
            .expect("the certificate is not trusted");
        assert_eq!(distrust.kind, ExceptionKind::ConnectionFailed, "{distrust}");
        let alert = log.line_with(&["TLS handshake failed", "alert"]);
        assert!(alert.contains(" INFO ") && alert.contains("peer=127.0.0.1:"), "{alert}");

        // A client that sends the warning alert `user_canceled` (as some do before they close): rustls
        // reports it, in builds with debug assertions only, and the RTI logs that at debug.
        let mut canceling = TcpStream::connect(tls_addr).unwrap();
        canceling.write_all(&USER_CANCELED_ALERT).unwrap();
        if cfg!(debug_assertions) {
            let canceled = log.line_with(&["UserCanceled"]);
            assert!(
                canceled.contains("DEBUG rustls: ") && canceled.contains("source=rustls::"),
                "{canceled}"
            );
        }
        drop(canceling);

        let pid = child.0.id().to_string();
        assert!(Command::new("kill").args(["-TERM", &pid]).status().expect("send SIGTERM").success());
        assert!(child.wait().success());
        let text = log.text();
        assert_eq!(text.matches("authorization refused").count(), 2, "{text}");
        assert!(!text.lines().any(|line| line.contains("rustls") && !line.contains("DEBUG ")), "{text}");
        // One line at info for the plain connections, one for the federate that distrusts the RTI.
        let failures = text.lines().filter(|line| line.contains("TLS handshake failed"));
        assert_eq!(failures.clone().filter(|line| line.contains(" INFO ")).count(), 2, "{text}");
        assert!(failures.filter(|line| line.contains("repeated=true")).count() >= 2, "{text}");
        assert!(!text.lines().any(|line| line.contains(&scan_peer) && !line.contains("DEBUG ")), "{text}");
    }

    #[test]
    fn a_port_in_use_is_reported_and_the_process_exits() {
        let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("tcp://{}", taken.local_addr().unwrap());
        let child = Command::new(BINARY)
            .args(["--listen", &address])
            .env_remove("MICRORTI_CONFIG")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("start the microrti binary");
        let mut child = Running(child);
        let status = child.wait();
        assert_eq!(status.code(), Some(1));
        let mut message = String::new();
        child.0.stderr.take().unwrap().read_to_string(&mut message).unwrap();
        assert!(message.contains("microrti: cannot open the listeners"), "{message}");
    }
}
